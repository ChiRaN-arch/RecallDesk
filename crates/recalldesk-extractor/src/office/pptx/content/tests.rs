use super::super::super::tests::fixtures;
use super::super::tests::{Entries, fixture};
use super::*;

fn nv(id: u32, wrapper: &str, props: &str, attrs: &str, placeholder: &str) -> String {
    format!(
        "<p:{wrapper}><p:cNvPr id='{id}' name='not a title' {attrs}/><p:{props}/><p:nvPr>{placeholder}</p:nvPr></p:{wrapper}>"
    )
}
fn body(paragraphs: &str) -> String {
    format!("<a:bodyPr/><a:lstStyle/>{paragraphs}")
}
fn paragraph(text: &str) -> String {
    format!("<a:p><a:r><a:t>{text}</a:t></a:r></a:p>")
}
fn shape(id: u32, attrs: &str, placeholder: &str, paragraphs: &str) -> String {
    format!(
        "<p:sp>{}<p:spPr/><p:txBody>{}</p:txBody></p:sp>",
        nv(id, "nvSpPr", "cNvSpPr", attrs, placeholder),
        body(paragraphs)
    )
}
fn group(id: u32, attrs: &str, children: &str) -> String {
    format!(
        "<p:grpSp>{}<p:grpSpPr/>{children}</p:grpSp>",
        nv(id, "nvGrpSpPr", "cNvGrpSpPr", attrs, "")
    )
}
fn slide(children: &str) -> String {
    format!(
        "<p:sld xmlns:p='{P}' xmlns:a='{A}' xmlns:r='{R}'><p:cSld><p:spTree>{}<p:grpSpPr/>{children}</p:spTree></p:cSld></p:sld>",
        nv(1, "nvGrpSpPr", "cNvGrpSpPr", "", "")
    )
}
fn notes_doc(children: &str) -> String {
    format!(
        "<p:notes xmlns:p='{P}' xmlns:a='{A}' xmlns:r='{R}'><p:cSld><p:spTree>{}<p:grpSpPr/>{children}</p:spTree></p:cSld></p:notes>",
        nv(1, "nvGrpSpPr", "cNvGrpSpPr", "", "")
    )
}
fn add_notes(entries: &mut Entries, slide_number: u32, part: &str, xml: &str) {
    let relative = |source: &str, target: &str| {
        let source_dir = source.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("");
        let from = source_dir.split('/').collect::<Vec<_>>();
        let to = target.split('/').collect::<Vec<_>>();
        let common = from
            .iter()
            .zip(&to)
            .take_while(|(left, right)| left == right)
            .count();
        std::iter::repeat_n("..", from.len() - common)
            .chain(to[common..].iter().copied())
            .collect::<Vec<_>>()
            .join("/")
    };
    let types = entries
        .iter_mut()
        .find(|(name, _)| name == "[Content_Types].xml")
        .unwrap();
    let types = String::from_utf8(types.1.clone()).unwrap();
    let override_entry = format!("<Override PartName='/{part}' ContentType='{NOTES_SLIDE}'/>");
    assert!(!types.contains(&override_entry));
    entries
        .iter_mut()
        .find(|(name, _)| name == "[Content_Types].xml")
        .unwrap()
        .1 = types
        .replace("</Types>", &format!("{override_entry}</Types>"))
        .into_bytes();
    let slide_part = format!("ppt/slides/s{slide_number}.xml");
    entries.push((
        format!("ppt/slides/_rels/s{slide_number}.xml.rels"),
        fixtures::rels(&[("notes", NOTES_SLIDE_REL, &relative(&slide_part, part))]),
    ));
    entries.push((part.to_owned(), xml.as_bytes().to_vec()));
    let (notes_dir, notes_file) = part.rsplit_once('/').unwrap();
    entries.push((
        format!("{notes_dir}/_rels/{notes_file}.rels"),
        fixtures::rels(&[("slide", SLIDE_REL, &relative(part, &slide_part))]),
    ));
}
fn set_slide(entries: &mut Entries, n: u32, xml: &str) {
    entries
        .iter_mut()
        .find(|(name, _)| name == &format!("ppt/slides/s{n}.xml"))
        .unwrap()
        .1 = xml.as_bytes().to_vec();
}
fn inspect(entries: &Entries) -> Result<StagedPresentation> {
    inspect_with_budget(entries, &ResourceBudget::default())
}
fn inspect_with_budget(entries: &Entries, budget: &ResourceBudget) -> Result<StagedPresentation> {
    extract(&fixtures::stored(entries), budget, &Cancellation::default())
}
fn texts(result: &StagedPresentation) -> Vec<&str> {
    result
        .slides
        .iter()
        .flat_map(|s| &s.paragraphs)
        .map(|p| p.text.as_str())
        .collect()
}
fn cell(attrs: &str, text: &str) -> String {
    format!(
        "<a:tc {attrs}><a:txBody>{}</a:txBody><a:tcPr/></a:tc>",
        body(&paragraph(text))
    )
}
fn table(id: u32, rows: &str) -> String {
    format!(
        "<p:graphicFrame>{}<p:xfrm/><a:graphic><a:graphicData uri='http://schemas.openxmlformats.org/drawingml/2006/table'><a:tbl><a:tblPr/><a:tblGrid><a:gridCol w='100'/><a:gridCol w='100'/></a:tblGrid>{rows}</a:tbl></a:graphicData></a:graphic></p:graphicFrame>",
        nv(id, "nvGraphicFramePr", "cNvGraphicFramePr", "", "")
    )
}
fn row(cells: &str) -> String {
    format!("<a:tr h='100'>{cells}</a:tr>")
}

#[test]
fn speaker_notes_follow_slide_relationships_and_keep_private_ordered_metadata() {
    let mut entries = fixture(2);
    set_slide(
        &mut entries,
        1,
        &slide(&shape(2, "", "", &paragraph("slide one"))),
    );
    set_slide(
        &mut entries,
        2,
        &slide(&shape(2, "", "", &paragraph("slide two"))),
    );
    let first = notes_doc(&shape(
        2,
        "",
        "<p:ph type='body' idx='1'/>",
        "<a:p><a:r><a:t xml:space='preserve'>  first </a:t></a:r><a:r><a:t>note</a:t></a:r><a:r><a:rPr><a:hlinkClick r:id='display-link'/></a:rPr><a:t>link</a:t></a:r><a:br/><a:fld id='field1' type='datetime'><a:t>display</a:t></a:fld></a:p><a:p><a:r><a:t>第二段</a:t></a:r></a:p>",
    ));
    let second = notes_doc(&shape(
        2,
        "",
        "<p:ph type='body'/>",
        &paragraph("second note"),
    ));
    add_notes(&mut entries, 1, "ppt/custom/notes-first.xml", &first);
    entries
        .iter_mut()
        .find(|(name, _)| name == "ppt/custom/_rels/notes-first.xml.rels")
        .unwrap()
        .1 = fixtures::rels(&[
        ("slide", SLIDE_REL, "../slides/s1.xml"),
        ("display-link", HYPERLINK, "../link.xml"),
    ]);
    entries.push(("ppt/link.xml".into(), b"<x/>".to_vec()));
    add_notes(
        &mut entries,
        2,
        "ppt/notesSlides/nonstandard-name.xml",
        &second,
    );

    let result = inspect(&entries).unwrap();
    assert_eq!(texts(&result), ["slide one", "slide two"]);
    assert_eq!(
        result
            .slides
            .iter()
            .map(|slide| slide.identity.ordinal)
            .collect::<Vec<_>>(),
        [1, 2]
    );
    let notes = result.slides[0].notes.as_ref().unwrap();
    assert_eq!(notes.part, "ppt/custom/notes-first.xml");
    assert_eq!(notes.body_shape_id, Some(2));
    assert_eq!(
        notes
            .paragraphs
            .iter()
            .map(|paragraph| (paragraph.ordinal, paragraph.text.as_str()))
            .collect::<Vec<_>>(),
        [(1, "  first notelink\ndisplay"), (2, "第二段")]
    );
    assert_eq!(
        result.slides[1].notes.as_ref().unwrap().part,
        "ppt/notesSlides/nonstandard-name.xml"
    );
    assert_eq!(
        result.slides[1].notes.as_ref().unwrap().paragraphs[0].text,
        "second note"
    );
    assert_eq!(result.segment_count, 5);
    assert_eq!(
        result.output_bytes,
        [
            "slide one",
            "slide two",
            "  first notelink\ndisplay",
            "第二段",
            "second note"
        ]
        .iter()
        .map(|text| text.len() as u64)
        .sum::<u64>()
    );
}

#[test]
fn notes_without_relationships_are_valid_and_empty_body_notes_keep_only_identity() {
    let mut entries = fixture(2);
    set_slide(&mut entries, 1, &slide(""));
    set_slide(&mut entries, 2, &slide(""));
    let empty_body = shape(2, "", "<p:ph type='body'/>", "");
    add_notes(
        &mut entries,
        1,
        "ppt/custom/empty-note.xml",
        &notes_doc(&empty_body),
    );
    let result = inspect(&entries).unwrap();
    assert_eq!(
        result.slides[0].notes.as_ref().unwrap().body_shape_id,
        Some(2)
    );
    assert!(
        result.slides[0]
            .notes
            .as_ref()
            .unwrap()
            .paragraphs
            .is_empty()
    );
    assert!(result.slides[1].notes.is_none());
    assert_eq!(result.segment_count, 0);
    assert_eq!(result.output_bytes, 0);
}

#[test]
fn only_visible_explicit_body_placeholders_emit_notes_text() {
    let mut entries = fixture(2);
    set_slide(&mut entries, 1, &slide(""));
    set_slide(
        &mut entries,
        2,
        &slide("").replace("<p:sld ", "<p:sld show='0' "),
    );
    let placeholders = [
        ("sldImg", "slide image"),
        ("sldNum", "slide number"),
        ("dt", "date"),
        ("hdr", "header"),
        ("ftr", "footer"),
    ]
    .iter()
    .enumerate()
    .map(|(index, (kind, text))| {
        shape(
            3 + index as u32,
            "",
            &format!("<p:ph type='{kind}'/>"),
            &paragraph(text),
        )
    })
    .collect::<String>();
    let content = format!(
        "{}{}{}{}",
        shape(2, "", "", &paragraph("arbitrary textbox")),
        placeholders,
        shape(8, "", "<p:ph/>", &paragraph("inherited body placeholder")),
        shape(9, "", "<p:ph type='body'/>", &paragraph("speaker note"))
    );
    add_notes(
        &mut entries,
        1,
        "ppt/custom/notes.xml",
        &notes_doc(&content),
    );
    add_notes(
        &mut entries,
        2,
        "ppt/custom/hidden-slide-notes.xml",
        &notes_doc(&shape(
            2,
            "",
            "<p:ph type='body'/>",
            &paragraph("hidden slide secret"),
        )),
    );

    let result = inspect(&entries).unwrap();
    let notes = result.slides[0].notes.as_ref().unwrap();
    assert_eq!(notes.body_shape_id, Some(9));
    assert_eq!(notes.paragraphs.len(), 1);
    assert_eq!(notes.paragraphs[0].text, "speaker note");
    assert_eq!(result.slides.len(), 1);
    assert!(
        result.slides[0]
            .notes
            .as_ref()
            .unwrap()
            .part
            .ends_with("notes.xml")
    );
    assert!(!format!("{result:?}").contains("hidden slide secret"));
}

#[test]
fn hidden_note_shapes_are_suppressed_and_contradictory_group_visibility_fails() {
    let mut entries = fixture(1);
    set_slide(&mut entries, 1, &slide(""));
    let hidden_shape = shape(
        2,
        "hidden='true'",
        "<p:ph type='body'/>",
        &paragraph("hidden shape text"),
    );
    add_notes(
        &mut entries,
        1,
        "ppt/custom/hidden-shape.xml",
        &notes_doc(&hidden_shape),
    );
    let result = inspect(&entries).unwrap();
    assert_eq!(result.slides[0].notes.as_ref().unwrap().body_shape_id, None);
    assert!(
        result.slides[0]
            .notes
            .as_ref()
            .unwrap()
            .paragraphs
            .is_empty()
    );
    assert!(!format!("{result:?}").contains("hidden shape text"));

    let mut entries = fixture(1);
    set_slide(&mut entries, 1, &slide(""));
    let hidden_group = group(
        2,
        "hidden='true'",
        &shape(
            3,
            "",
            "<p:ph type='body'/>",
            &paragraph("hidden group text"),
        ),
    );
    add_notes(
        &mut entries,
        1,
        "ppt/custom/hidden-group.xml",
        &notes_doc(&hidden_group),
    );
    let result = inspect(&entries).unwrap();
    assert_eq!(result.slides[0].notes.as_ref().unwrap().body_shape_id, None);
    assert!(
        result.slides[0]
            .notes
            .as_ref()
            .unwrap()
            .paragraphs
            .is_empty()
    );
    assert!(!format!("{result:?}").contains("hidden group text"));

    let mut entries = fixture(1);
    set_slide(&mut entries, 1, &slide(""));
    let contradictory = group(
        2,
        "hidden='true'",
        &shape(
            3,
            "hidden='false'",
            "<p:ph type='body'/>",
            &paragraph("conflict"),
        ),
    );
    add_notes(
        &mut entries,
        1,
        "ppt/custom/contradictory.xml",
        &notes_doc(&contradictory),
    );
    assert_eq!(inspect(&entries), Err(OfficeError::Xml));
}

#[test]
fn malformed_visibility_and_ambiguous_notes_body_shapes_fail_closed() {
    for (attrs, body_count) in [("hidden='yes'", 1), ("hidden='true'", 2)] {
        let mut entries = fixture(1);
        set_slide(&mut entries, 1, &slide(""));
        let first = shape(2, attrs, "<p:ph type='body'/>", &paragraph("first"));
        let second = if body_count == 2 {
            shape(3, "", "<p:ph type='body'/>", &paragraph("second"))
        } else {
            String::new()
        };
        add_notes(
            &mut entries,
            1,
            "ppt/custom/ambiguous.xml",
            &notes_doc(&format!("{first}{second}")),
        );
        assert!(inspect(&entries).is_err());
    }
}

#[test]
fn notes_relationships_require_unique_canonical_reciprocal_identities_and_types() {
    let mut entries = fixture(2);
    set_slide(&mut entries, 1, &slide(""));
    set_slide(&mut entries, 2, &slide(""));
    add_notes(
        &mut entries,
        1,
        "ppt/custom/notes.xml",
        &notes_doc(&shape(2, "", "<p:ph type='body'/>", &paragraph("note"))),
    );
    let notes_rels = entries
        .iter_mut()
        .find(|(name, _)| name == "ppt/custom/_rels/notes.xml.rels")
        .unwrap();
    notes_rels.1 = fixtures::rels(&[("slide", SLIDE_REL, "../slides/s2.xml")]);
    assert_eq!(inspect(&entries), Err(OfficeError::RelationshipCycle));

    let mut entries = fixture(1);
    set_slide(&mut entries, 1, &slide(""));
    add_notes(
        &mut entries,
        1,
        "ppt/custom/notes.xml",
        &notes_doc(&shape(2, "", "<p:ph type='body'/>", &paragraph("note"))),
    );
    let slide_rels = entries
        .iter_mut()
        .find(|(name, _)| name == "ppt/slides/_rels/s1.xml.rels")
        .unwrap();
    slide_rels.1 = fixtures::rels(&[
        ("notes", NOTES_SLIDE_REL, "../custom/notes.xml"),
        ("notes2", NOTES_SLIDE_REL, "../custom/notes.xml"),
    ]);
    assert_eq!(inspect(&entries), Err(OfficeError::RelationshipCycle));

    for (from, to) in [
        (NOTES_SLIDE, "application/xml"),
        ("<p:notes ", "<p:wrong "),
        (P, "urn:wrong"),
    ] {
        let mut entries = fixture(1);
        set_slide(&mut entries, 1, &slide(""));
        add_notes(
            &mut entries,
            1,
            "ppt/custom/notes.xml",
            &notes_doc(&shape(2, "", "<p:ph type='body'/>", &paragraph("note"))),
        );
        let target = if from == NOTES_SLIDE {
            "[Content_Types].xml"
        } else {
            "ppt/custom/notes.xml"
        };
        let item = entries.iter_mut().find(|(name, _)| name == target).unwrap();
        let text = String::from_utf8(item.1.clone()).unwrap();
        assert!(text.contains(from));
        item.1 = text.replace(from, to).into_bytes();
        assert!(inspect(&entries).is_err(), "{from}");
    }

    let mut entries = fixture(1);
    set_slide(&mut entries, 1, &slide(""));
    add_notes(
        &mut entries,
        1,
        "ppt/custom/notes.xml",
        &notes_doc(&shape(2, "", "<p:ph type='body'/>", &paragraph("note"))),
    );
    let rels = entries
        .iter_mut()
        .find(|(name, _)| name == "ppt/slides/_rels/s1.xml.rels")
        .unwrap();
    rels.1 = String::from_utf8(rels.1.clone())
        .unwrap()
        .replace("Target=", "TargetMode='External' Target=")
        .into_bytes();
    assert_eq!(inspect(&entries), Err(OfficeError::Unsupported));
}

#[test]
fn notes_master_is_not_extracted_and_late_notes_failure_discards_all_staging() {
    let mut entries = fixture(1);
    set_slide(
        &mut entries,
        1,
        &slide(&shape(2, "", "", &paragraph("slide text"))),
    );
    add_notes(
        &mut entries,
        1,
        "ppt/custom/notes.xml",
        &notes_doc(&shape(
            3,
            "",
            "<p:ph type='body'/>",
            &paragraph("note text"),
        )),
    );
    entries.push((
        "ppt/custom/notesMasters/master.xml".into(),
        format!(
            "<p:notesMaster xmlns:p='{P}' xmlns:a='{A}'><p:cSld><p:spTree><a:t>master-only secret</a:t></p:spTree></p:cSld></p:notesMaster>"
        )
        .into_bytes(),
    ));
    let types = entries
        .iter_mut()
        .find(|(name, _)| name == "[Content_Types].xml")
        .unwrap();
    types.1 = String::from_utf8(types.1.clone())
        .unwrap()
        .replace(
            "</Types>",
            &format!(
                "<Override PartName='/ppt/custom/notesMasters/master.xml' ContentType='{NOTES_MASTER}'/></Types>"
            ),
        )
        .into_bytes();
    let rels = entries
        .iter_mut()
        .find(|(name, _)| name == "ppt/custom/_rels/notes.xml.rels")
        .unwrap();
    rels.1 = fixtures::rels(&[
        ("slide", SLIDE_REL, "../slides/s1.xml"),
        ("master", NOTES_MASTER_REL, "notesMasters/master.xml"),
    ]);
    let result = inspect(&entries).unwrap();
    assert_eq!(
        result.slides[0].notes.as_ref().unwrap().paragraphs[0].text,
        "note text"
    );
    assert!(!format!("{result:?}").contains("master-only secret"));

    let mut entries = fixture(2);
    set_slide(
        &mut entries,
        1,
        &slide(&shape(2, "", "", &paragraph("already staged"))),
    );
    set_slide(&mut entries, 2, &slide(""));
    add_notes(
        &mut entries,
        1,
        "ppt/custom/notes-first.xml",
        &notes_doc(&shape(
            2,
            "",
            "<p:ph type='body'/>",
            &paragraph("first note"),
        )),
    );
    add_notes(
        &mut entries,
        2,
        "ppt/custom/notes-late.xml",
        "<p:wrong xmlns:p='http://schemas.openxmlformats.org/presentationml/2006/main'/>",
    );
    assert_eq!(inspect(&entries), Err(OfficeError::Unsupported));
}

#[test]
fn notes_extraction_uses_cumulative_work_budgets_and_observes_cancellation() {
    let mut entries = fixture(1);
    set_slide(
        &mut entries,
        1,
        &slide(&shape(2, "", "", &paragraph("slide"))),
    );
    add_notes(
        &mut entries,
        1,
        "ppt/custom/notes.xml",
        &notes_doc(&shape(2, "", "<p:ph type='body'/>", &paragraph("note"))),
    );
    let data = fixtures::stored(&entries);
    let budget = ResourceBudget::default();
    let cancel = Cancellation::default();
    let mut work = Work::new(&budget, &cancel).unwrap();
    let mut package = Package::open(&data, &mut work).unwrap();
    extract_package(&mut package, &mut work).unwrap();
    let whole = entries
        .iter()
        .map(|(_, bytes)| bytes.len() as u64)
        .sum::<u64>();
    let presentation = entries
        .iter()
        .find(|(name, _)| name == "ppt/presentation.xml")
        .unwrap()
        .1
        .len() as u64;
    let slide_bytes = entries
        .iter()
        .find(|(name, _)| name == "ppt/slides/s1.xml")
        .unwrap()
        .1
        .len() as u64;
    let notes_bytes = entries
        .iter()
        .find(|(name, _)| name == "ppt/custom/notes.xml")
        .unwrap()
        .1
        .len() as u64;
    assert_eq!(
        work.decompressed,
        whole + presentation + 2 * slide_bytes + notes_bytes
    );
    assert_eq!(work.xml_bytes, work.decompressed);
    let mut exact = budget.clone();
    exact.limits.max_decompressed_bytes = work.decompressed;
    exact.limits.max_xml_events = work.xml_events;
    assert!(inspect_with_budget(&entries, &exact).is_ok());
    exact.limits.max_decompressed_bytes -= 1;
    assert_eq!(
        extract(&data, &exact, &Cancellation::default()),
        Err(OfficeError::Limit)
    );

    let mut large = fixture(1);
    set_slide(
        &mut large,
        1,
        &slide(&shape(2, "", "", &paragraph(&"s".repeat(600)))),
    );
    add_notes(
        &mut large,
        1,
        "ppt/custom/large-notes.xml",
        &notes_doc(&shape(
            2,
            "",
            "<p:ph type='body'/>",
            &paragraph(&"n".repeat(600)),
        )),
    );
    let mut limited = ResourceBudget::default();
    limited.limits.max_output_text_bytes = 1100;
    assert_eq!(
        inspect_with_budget(&large, &limited),
        Err(OfficeError::Limit)
    );

    let budget = ResourceBudget::default();
    let cancel = Cancellation::default();
    let trigger = cancel.clone();
    let steps = std::rc::Rc::new(std::cell::Cell::new(0));
    let seen = steps.clone();
    CONTENT_STEP.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move || {
            seen.set(seen.get() + 1);
            if seen.get() == 4 {
                trigger.cancel();
            }
        }))
    });
    let outcome = extract(&data, &budget, &cancel);
    CONTENT_STEP.with(|hook| *hook.borrow_mut() = None);
    assert_eq!(steps.get(), 4);
    assert_eq!(outcome, Err(OfficeError::Cancelled));

    let mut budget = ResourceBudget::default();
    budget.limits.parsing_duration = std::time::Duration::from_secs(1);
    let steps = std::rc::Rc::new(std::cell::Cell::new(0));
    let seen = steps.clone();
    CONTENT_STEP.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move || {
            seen.set(seen.get() + 1);
            if seen.get() == 4 {
                std::thread::sleep(std::time::Duration::from_millis(1100));
            }
        }))
    });
    let outcome = extract(&data, &budget, &Cancellation::default());
    CONTENT_STEP.with(|hook| *hook.borrow_mut() = None);
    assert_eq!(steps.get(), 4);
    assert_eq!(outcome, Err(OfficeError::TimedOut));
}

#[test]
fn slides_follow_presentation_order_and_hidden_ordinals_are_preserved() {
    let mut entries = fixture(3);
    for n in 1..=3 {
        set_slide(
            &mut entries,
            n,
            &slide(&shape(2, "", "", &paragraph(&format!("slide {n}")))),
        );
    }
    let presentation = &mut entries
        .iter_mut()
        .find(|(name, _)| name == "ppt/presentation.xml")
        .unwrap()
        .1;
    *presentation = String::from_utf8(presentation.clone()).unwrap().replace(
        "<p:sldId id='256' r:id='r1'/><p:sldId id='257' r:id='r2'/><p:sldId id='258' r:id='r3'/>",
        "<p:sldId id='258' r:id='r3'/><p:sldId id='257' r:id='r2'/><p:sldId id='256' r:id='r1'/>").into_bytes();
    set_slide(
        &mut entries,
        2,
        &slide(&shape(2, "", "", &paragraph("secret"))).replace("<p:sld ", "<p:sld show='0' "),
    );
    entries.reverse();
    let result = inspect(&entries).unwrap();
    assert_eq!(texts(&result), ["slide 3", "slide 1"]);
    assert_eq!(
        result
            .slides
            .iter()
            .map(|s| (s.identity.ordinal, s.identity.slide_id))
            .collect::<Vec<_>>(),
        [(1, 258), (3, 256)]
    );
    assert_eq!(result.slides[0].identity.part, "ppt/slides/s3.xml");
}

#[test]
fn explicit_title_classification_is_not_inferred_from_other_attributes() {
    let mut entries = fixture(1);
    let children = format!(
        "{}{}{}{}",
        shape(2, "", "<p:ph type='title'/>", &paragraph("title")),
        shape(3, "", "<p:ph type='ctrTitle'/>", &paragraph("centered")),
        shape(
            4,
            "title='fake title'",
            "<p:ph idx='0'/>",
            &paragraph("ordinary")
        ),
        shape(5, "", "", &paragraph("also ordinary"))
    );
    set_slide(&mut entries, 1, &slide(&children));
    let result = inspect(&entries).unwrap();
    assert_eq!(
        result.slides[0]
            .shapes
            .iter()
            .map(|s| s.title)
            .collect::<Vec<_>>(),
        [
            TitleKind::None,
            TitleKind::Title,
            TitleKind::CenteredTitle,
            TitleKind::None,
            TitleKind::None
        ]
    );
}

#[test]
fn unicode_runs_fields_whitespace_entities_and_breaks_stay_in_separate_paragraphs() {
    let mut entries = fixture(1);
    let paragraphs = "<a:p><a:r><a:t xml:space='preserve'>  A &#x1F600; </a:t></a:r><a:r><a:t>β&amp;中</a:t></a:r><a:br/><a:fld id='{00000000-0000-0000-0000-000000000001}' type='slidenum'><a:rPr lang='en-US'/><a:t>7</a:t></a:fld></a:p><a:p><a:r><a:t>next&#9;line&#10;</a:t></a:r></a:p><a:p/>";
    set_slide(&mut entries, 1, &slide(&shape(2, "", "", paragraphs)));
    let result = inspect(&entries).unwrap();
    assert_eq!(texts(&result), ["  A 😀 β&中\n7", "next\tline\n", ""]);
    assert_eq!(
        result.slides[0]
            .paragraphs
            .iter()
            .map(|p| p.ordinal)
            .collect::<Vec<_>>(),
        [1, 2, 3]
    );
    assert_eq!(
        result.output_bytes,
        texts(&result).iter().map(|t| t.len() as u64).sum::<u64>()
    );
    assert_eq!(result.segment_count, 3);
}

#[test]
fn hyperlinks_keep_display_text_without_resolution_and_external_packages_fail() {
    let mut entries = fixture(2);
    set_slide(&mut entries, 2, &slide(""));
    let paragraphs = "<a:p><a:r><a:rPr><a:hlinkClick r:id='jump' action='ppaction://hlinksldjump' tooltip='not content'/></a:rPr><a:t>display only</a:t></a:r></a:p>";
    set_slide(&mut entries, 1, &slide(&shape(2, "", "", paragraphs)));
    entries.push((
        "ppt/slides/_rels/s1.xml.rels".into(),
        fixtures::rels(&[("jump", HYPERLINK, "s2.xml")]),
    ));
    assert_eq!(texts(&inspect(&entries).unwrap()), ["display only"]);
    let relationship = &mut entries.last_mut().unwrap().1;
    *relationship = String::from_utf8(relationship.clone())
        .unwrap()
        .replace("Target=", "TargetMode='External' Target=")
        .into_bytes();
    assert_eq!(inspect(&entries), Err(OfficeError::Unsupported));
    entries.pop();
    assert_eq!(inspect(&entries), Err(OfficeError::Missing));
}

#[test]
fn nested_groups_preserve_tree_order_and_shape_ancestor_context() {
    let mut entries = fixture(1);
    let children = format!(
        "{}{}{}",
        shape(2, "", "", &paragraph("first")),
        group(
            3,
            "",
            &format!(
                "{}{}",
                shape(4, "", "", &paragraph("nested")),
                group(5, "", &shape(6, "", "", &paragraph("deep")))
            )
        ),
        shape(7, "", "", &paragraph("last"))
    );
    set_slide(&mut entries, 1, &slide(&children));
    let result = inspect(&entries).unwrap();
    assert_eq!(texts(&result), ["first", "nested", "deep", "last"]);
    assert_eq!(
        result.slides[0]
            .shapes
            .iter()
            .find(|s| s.id == 6)
            .unwrap()
            .ancestors,
        [1, 3, 5]
    );
    assert_eq!(
        result.slides[0]
            .paragraphs
            .iter()
            .map(|p| p.shape_id)
            .collect::<Vec<_>>(),
        [2, 4, 6, 7]
    );
}

#[test]
fn hidden_shapes_groups_and_tables_emit_neither_text_nor_shape_metadata() {
    let mut entries = fixture(1);
    let children = format!(
        "{}{}{}",
        shape(2, "hidden='true'", "", &paragraph("secret")),
        group(
            3,
            "hidden='1'",
            &format!(
                "{}{}",
                shape(4, "hidden='false'", "", &paragraph("secret descendant")),
                table(
                    5,
                    &row(&format!(
                        "{}{}",
                        cell("", "secret table"),
                        cell("", "also secret")
                    ))
                )
            )
        ),
        shape(6, "hidden='0'", "", &paragraph("visible"))
    );
    set_slide(&mut entries, 1, &slide(&children));
    let result = inspect(&entries).unwrap();
    assert_eq!(texts(&result), ["visible"]);
    assert_eq!(
        result.slides[0]
            .shapes
            .iter()
            .map(|s| s.id)
            .collect::<Vec<_>>(),
        [1, 6]
    );
}

#[test]
fn malformed_visibility_duplicate_ids_and_late_nonvisual_declarations_fail() {
    for attrs in [
        "hidden='False'",
        "hidden='2'",
        "hidden=' 1 '",
        "hidden='1' hidden='0'",
        "p:hidden='1'",
    ] {
        let mut entries = fixture(1);
        set_slide(
            &mut entries,
            1,
            &slide(&shape(2, attrs, "", &paragraph("hidden?"))),
        );
        assert!(inspect(&entries).is_err(), "{attrs}");
    }
    for id in ["0", "4294967296", "-1", "", "1"] {
        let mut entries = fixture(1);
        set_slide(
            &mut entries,
            1,
            &slide(&shape(2, "", "", &paragraph("x")).replace("id='2'", &format!("id='{id}'"))),
        );
        assert!(inspect(&entries).is_err(), "{id}");
    }
    let mut entries = fixture(1);
    set_slide(
        &mut entries,
        1,
        &slide(&format!("{}{}", shape(2, "", "", ""), group(2, "", ""))),
    );
    assert_eq!(inspect(&entries), Err(OfficeError::Xml));
    let malformed = format!(
        "<p:sp><p:txBody>{}</p:txBody>{}<p:spPr/></p:sp>",
        body(&paragraph("late")),
        nv(2, "nvSpPr", "cNvSpPr", "hidden='true'", "")
    );
    set_slide(&mut entries, 1, &slide(&malformed));
    assert!(inspect(&entries).is_err());
}

#[test]
fn tables_preserve_physical_order_and_local_table_paragraph_locations() {
    let mut entries = fixture(1);
    let rows = format!(
        "{}{}",
        row(&format!("{}{}", cell("", "a"), cell("", "b"))),
        row(&format!("{}{}", cell("", "c"), cell("", "d")))
    );
    set_slide(
        &mut entries,
        1,
        &slide(&format!(
            "{}{}",
            table(2, &rows),
            table(3, &row(&format!("{}{}", cell("", "e"), cell("", "f"))))
        )),
    );
    let result = inspect(&entries).unwrap();
    assert_eq!(texts(&result), ["a", "b", "c", "d", "e", "f"]);
    assert_eq!(
        result.slides[0]
            .paragraphs
            .iter()
            .map(|p| (p.shape_id, p.cell.unwrap(), p.ordinal))
            .collect::<Vec<_>>(),
        [
            (
                2,
                CellLocation {
                    table: 1,
                    row: 1,
                    cell: 1
                },
                1
            ),
            (
                2,
                CellLocation {
                    table: 1,
                    row: 1,
                    cell: 2
                },
                1
            ),
            (
                2,
                CellLocation {
                    table: 1,
                    row: 2,
                    cell: 1
                },
                1
            ),
            (
                2,
                CellLocation {
                    table: 1,
                    row: 2,
                    cell: 2
                },
                1
            ),
            (
                3,
                CellLocation {
                    table: 2,
                    row: 1,
                    cell: 1
                },
                1
            ),
            (
                3,
                CellLocation {
                    table: 2,
                    row: 1,
                    cell: 2
                },
                1
            ),
        ]
    );
}

#[test]
fn cell_paragraphs_keep_runs_breaks_and_aggregate_limits_across_tables() {
    let mut entries = fixture(1);
    let paragraphs = "<a:p><a:r><a:t>A</a:t></a:r><a:br/><a:r><a:t>B</a:t></a:r></a:p><a:p><a:r><a:t>C</a:t></a:r></a:p>";
    let first = format!(
        "<a:tc><a:txBody>{}</a:txBody><a:tcPr/></a:tc>",
        body(paragraphs)
    );
    set_slide(
        &mut entries,
        1,
        &slide(&table(2, &row(&format!("{}{}", first, cell("", "D"))))),
    );
    let result = inspect(&entries).unwrap();
    assert_eq!(texts(&result), ["A\nB", "C", "D"]);
    assert_eq!(result.slides[0].paragraphs[1].ordinal, 2);
    assert_eq!(result.slides[0].paragraphs[1].cell.unwrap().cell, 1);

    let one_row = row(&format!("{}{}", cell("", "x"), cell("", "y")));
    set_slide(
        &mut entries,
        1,
        &slide(&format!("{}{}", table(2, &one_row), table(3, &one_row))),
    );
    let mut budget = ResourceBudget::default();
    budget.limits.max_segments = 3;
    assert_eq!(
        extract(
            &fixtures::stored(&entries),
            &budget,
            &Cancellation::default()
        ),
        Err(OfficeError::Limit)
    );
}

#[test]
fn rectangular_merges_keep_only_physically_stored_text_once() {
    let mut entries = fixture(1);
    for rows in [
        row(&format!(
            "{}{}",
            cell("gridSpan='2'", "anchor"),
            cell("hMerge='1'", "continuation")
        )),
        format!(
            "{}{}",
            row(&format!(
                "{}{}",
                cell("rowSpan='2'", "anchor"),
                cell("", "right")
            )),
            row(&format!(
                "{}{}",
                cell("vMerge='true'", "below"),
                cell("", "bottom right")
            ))
        ),
        format!(
            "{}{}",
            row(&format!(
                "{}{}",
                cell("gridSpan='2' rowSpan='2'", "anchor"),
                cell("hMerge='1'", "right")
            )),
            row(&format!(
                "{}{}",
                cell("vMerge='1'", "below"),
                cell("hMerge='1' vMerge='1'", "corner")
            ))
        ),
    ] {
        set_slide(&mut entries, 1, &slide(&table(2, &rows)));
        let result = inspect(&entries).unwrap();
        assert_eq!(texts(&result).iter().filter(|s| **s == "anchor").count(), 1);
        assert_eq!(
            result.segment_count,
            if rows.matches("<a:tr ").count() == 1 {
                2
            } else {
                4
            }
        );
    }
}

#[test]
fn invalid_grids_and_contradictory_merge_flags_fail() {
    for rows in [
        row(&cell("", "too few")),
        row(&format!(
            "{}{}{}",
            cell("", "a"),
            cell("", "b"),
            cell("", "extra")
        )),
        row(&format!("{}{}", cell("gridSpan='0'", "a"), cell("", "b"))),
        row(&format!(
            "{}{}",
            cell("gridSpan='3'", "a"),
            cell("hMerge='1'", "b")
        )),
        row(&format!("{}{}", cell("rowSpan='2'", "a"), cell("", "b"))),
        row(&format!("{}{}", cell("hMerge='1'", "a"), cell("", "b"))),
        row(&format!(
            "{}{}",
            cell("gridSpan='2'", "a"),
            cell("", "missing continuation")
        )),
        row(&format!(
            "{}{}",
            cell("gridSpan='2'", "a"),
            cell("hMerge='1' gridSpan='2'", "conflict")
        )),
        row(&format!("{}{}", cell("vMerge='1'", "a"), cell("", "b"))),
    ] {
        let mut entries = fixture(1);
        set_slide(&mut entries, 1, &slide(&table(2, &rows)));
        assert!(inspect(&entries).is_err(), "{rows}");
    }
}

#[test]
fn unknown_text_sources_and_extensions_fail_and_formatting_never_becomes_text() {
    let mut entries = fixture(1);
    let ordinary = shape(2, "descr='attribute secret'", "", &paragraph("display"));
    let formatted = ordinary.replace("<p:spPr/>", "<p:spPr><a:xfrm><a:off x='100' y='100'/><a:ext cx='100' cy='100'/></a:xfrm><a:prstGeom prst='rect'><a:avLst/></a:prstGeom></p:spPr>");
    set_slide(&mut entries, 1, &slide(&formatted));
    assert_eq!(texts(&inspect(&entries).unwrap()), ["display"]);
    set_slide(
        &mut entries,
        1,
        &slide(&shape(
            2,
            "",
            "<p:ph type='sldImg'/>",
            &paragraph("placeholder display"),
        )),
    );
    assert_eq!(inspect(&entries), Err(OfficeError::Unsupported));
    for child in [
        "<p:pic/>",
        "<p:extLst/>",
        "<p:oleObj/>",
        "<p:cxnSp/>",
        "<p:unknown><a:t>secret</a:t></p:unknown>",
    ] {
        set_slide(&mut entries, 1, &slide(&format!("{ordinary}{child}")));
        assert!(inspect(&entries).is_err(), "{child}");
    }
    for replacement in [
        "<a:unknown><a:t>secret</a:t></a:unknown>",
        "<a:r><a:t>one</a:t><a:t>two</a:t></a:r>",
        "<a:r><a:rPr><a:unknown/></a:rPr><a:t>secret</a:t></a:r>",
    ] {
        set_slide(
            &mut entries,
            1,
            &slide(&ordinary.replace("<a:r><a:t>display</a:t></a:r>", replacement)),
        );
        assert!(inspect(&entries).is_err());
    }
    set_slide(
        &mut entries,
        1,
        &slide(&table(
            2,
            &row(&format!("{}{}", cell("", "a"), cell("", "b"))),
        ))
        .replace(
            "http://schemas.openxmlformats.org/drawingml/2006/table",
            "urn:chart",
        ),
    );
    assert_eq!(inspect(&entries), Err(OfficeError::Unsupported));
}

#[test]
fn empty_slides_shapes_and_paragraphs_remain_distinct() {
    let mut entries = fixture(2);
    set_slide(&mut entries, 2, &slide(""));
    set_slide(&mut entries, 1, &slide(&shape(2, "", "", "<a:p/>")));
    let result = inspect(&entries).unwrap();
    assert_eq!(result.slides.len(), 2);
    assert_eq!(texts(&result), [""]);
    assert!(result.slides[1].paragraphs.is_empty());
    assert_eq!(result.segment_count, 1);
}

#[test]
fn aggregate_output_metadata_shapes_paragraphs_rows_cells_and_depth_are_bounded() {
    let mut entries = fixture(2);
    for n in 1..=2 {
        set_slide(
            &mut entries,
            n,
            &slide(&shape(2, "", "", &paragraph(&"x".repeat(700)))),
        );
    }
    let mut budget = ResourceBudget::default();
    budget.limits.max_output_text_bytes = 1024;
    assert_eq!(
        extract(
            &fixtures::stored(&entries),
            &budget,
            &Cancellation::default()
        ),
        Err(OfficeError::Limit)
    );
    budget = ResourceBudget::default();
    budget.limits.max_decoded_text_bytes = 1024;
    assert_eq!(
        extract(
            &fixtures::stored(&entries),
            &budget,
            &Cancellation::default()
        ),
        Err(OfficeError::Limit)
    );
    let mut entries = fixture(1);
    for content in [
        format!("{}{}", shape(2, "", "", ""), shape(3, "", "", "")),
        shape(2, "", "", "<a:p/><a:p/><a:p/>"),
        table(
            2,
            &format!(
                "{}{}",
                row(&format!("{}{}", cell("", "a"), cell("", "b"))),
                row(&format!("{}{}", cell("", "c"), cell("", "d")))
            ),
        ),
        table(
            2,
            &format!(
                "{}{}{}",
                row(&format!("{}{}", cell("", "a"), cell("", "b"))),
                row(&format!("{}{}", cell("", "c"), cell("", "d"))),
                row(&format!("{}{}", cell("", "e"), cell("", "f")))
            ),
        ),
    ] {
        set_slide(&mut entries, 1, &slide(&content));
        budget = ResourceBudget::default();
        budget.limits.max_segments = 2;
        assert_eq!(
            extract(
                &fixtures::stored(&entries),
                &budget,
                &Cancellation::default()
            ),
            Err(OfficeError::Limit)
        );
    }
    let mut nested = shape(20, "", "", &paragraph("too deep"));
    for id in (2..=10).rev() {
        nested = group(id, "", &nested);
    }
    set_slide(&mut entries, 1, &slide(&nested));
    assert_eq!(inspect(&entries), Err(OfficeError::Limit));
}

#[test]
fn retained_metadata_admission_is_checked_before_staging() {
    let xml = slide(&shape(2, "", "", &paragraph("x")));
    let budget = ResourceBudget::default();
    let cancel = Cancellation::default();
    let mut work = Work::new(&budget, &cancel).unwrap();
    let mut totals = Totals {
        retained: budget.limits.max_decoded_text_bytes - 1,
        ..Totals::default()
    };
    assert!(matches!(
        Tree::parse(xml.as_bytes(), &mut work, &mut totals),
        Err(OfficeError::Limit)
    ));
}

#[test]
fn cancellation_during_later_slide_and_late_failures_discard_all_staged_text() {
    let mut entries = fixture(2);
    for n in 1..=2 {
        set_slide(
            &mut entries,
            n,
            &slide(&shape(2, "", "", &paragraph("staged"))),
        );
    }
    let data = fixtures::stored(&entries);
    let budget = ResourceBudget::default();
    let cancel = Cancellation::default();
    let trigger = cancel.clone();
    let steps = std::rc::Rc::new(std::cell::Cell::new(0));
    let seen = steps.clone();
    CONTENT_STEP.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move || {
            seen.set(seen.get() + 1);
            if seen.get() == 4 {
                trigger.cancel();
            }
        }))
    });
    let result = extract(&data, &budget, &cancel);
    CONTENT_STEP.with(|hook| *hook.borrow_mut() = None);
    assert_eq!(steps.get(), 4);
    assert_eq!(result, Err(OfficeError::Cancelled));
    set_slide(&mut entries, 2, &slide("<p:unsupported/>"));
    assert_eq!(inspect(&entries), Err(OfficeError::Unsupported));
    let cancel = Cancellation::default();
    let mut work = Work::new(&budget, &cancel).unwrap();
    let mut package = Package::open(&data, &mut work).unwrap();
    work.started = std::time::Instant::now() - budget.limits.parsing_duration;
    assert_eq!(
        extract_package(&mut package, &mut work),
        Err(OfficeError::TimedOut)
    );
}

#[test]
fn retained_package_reads_and_xml_processing_remain_exactly_cumulative() {
    let mut entries = fixture(2);
    for n in 1..=2 {
        set_slide(
            &mut entries,
            n,
            &slide(&shape(2, "", "", &paragraph("text"))),
        );
    }
    let data = fixtures::stored(&entries);
    let budget = ResourceBudget::default();
    let cancel = Cancellation::default();
    let mut work = Work::new(&budget, &cancel).unwrap();
    let mut package = Package::open(&data, &mut work).unwrap();
    extract_package(&mut package, &mut work).unwrap();
    let whole: u64 = entries.iter().map(|(_, b)| b.len() as u64).sum();
    let presentation = entries
        .iter()
        .find(|(n, _)| n == "ppt/presentation.xml")
        .unwrap()
        .1
        .len() as u64;
    let slides: u64 = entries
        .iter()
        .filter(|(n, _)| n.starts_with("ppt/slides/"))
        .map(|(_, b)| b.len() as u64)
        .sum();
    assert_eq!(work.decompressed, whole + presentation + 2 * slides);
    assert_eq!(work.xml_bytes, work.decompressed);
    let mut exact = budget.clone();
    exact.limits.max_decompressed_bytes = work.decompressed;
    exact.limits.max_xml_events = work.xml_events;
    assert!(extract(&data, &exact, &cancel).is_ok());
    exact.limits.max_decompressed_bytes -= 1;
    assert_eq!(extract(&data, &exact, &cancel), Err(OfficeError::Limit));
}

#[test]
fn public_publication_uses_shared_slide_metadata_and_typed_locations() {
    let mut entries = fixture(2);
    set_slide(
        &mut entries,
        1,
        &slide(&shape(2, "", "<p:ph type='title'/>", &paragraph("Title"))),
    );
    set_slide(&mut entries, 2, &slide(""));
    let request = crate::ExtractionRequest {
        job_id: crate::JobId(7),
        source: crate::AuthorizedSourceIdentity {
            root_id: 1,
            file_id: 2,
            observation_id: 3,
        },
        format_hint: crate::DocumentFormat::Presentation,
        filename_hint: Some("anything.bin".into()),
        bytes: fixtures::stored(&entries),
    };
    let result = super::extract_public(
        &request,
        &ResourceBudget::default(),
        &Cancellation::default(),
    );
    assert_eq!(result.state, crate::ExtractionState::Completed);
    assert_eq!(result.presentation_slides.len(), 2);
    assert_eq!(
        result.presentation_slides[0].id,
        crate::PresentationSlideId(1)
    );
    assert_eq!(result.presentation_slides[0].presentation_ordinal, 1);
    assert_eq!(result.segments.len(), 1);
    assert!(matches!(
        result.segments[0].location,
        crate::SourceLocation::PresentationText {
            title_kind: crate::PresentationTitleKind::Title,
            role: crate::PresentationContentRole::SlideText,
            ..
        }
    ));
    assert_eq!(result.statistics.segment_count, 1);
    let encoded = crate::ipc::encode_result(
        &result,
        ResourceBudget::default().limits.max_ipc_response_bytes,
    )
    .unwrap();
    let decoded = crate::ipc::decode_message(
        &encoded,
        ResourceBudget::default().limits.max_ipc_response_bytes,
    )
    .unwrap();
    let crate::IpcMessage::Result(decoded) = decoded else {
        panic!("result expected")
    };
    assert_eq!(decoded.presentation_slides, result.presentation_slides);
}

#[test]
fn publication_metadata_cancellation_deadline_and_empty_notes() {
    let mut entries = fixture(1);
    set_slide(
        &mut entries,
        1,
        &slide(&shape(2, "", "", &paragraph("text"))),
    );
    add_notes(&mut entries, 1, "ppt/notes/n.xml", &notes_doc(""));
    let b = ResourceBudget::default();
    let c = Cancellation::default();
    let data = fixtures::stored(&entries);
    let staged = || extract(&data, &b, &c).unwrap();
    let start = std::time::Instant::now();
    let (metadata, segments, _, _) = publish(staged(), &b, &c, start).unwrap();
    assert_eq!(metadata.0[0].notes_part.as_deref(), Some("ppt/notes/n.xml"));
    assert_eq!(segments.len(), 1);
    let mut limited = b.clone();
    limited.limits.max_decoded_text_bytes = 1;
    assert!(matches!(
        publish(staged(), &limited, &c, start),
        Err(OfficeError::Limit)
    ));
    let cancelled = Cancellation::default();
    cancelled.cancel();
    assert!(matches!(
        publish(staged(), &b, &cancelled, start),
        Err(OfficeError::Cancelled)
    ));
    assert!(matches!(
        publish(staged(), &b, &c, start - b.limits.parsing_duration),
        Err(OfficeError::TimedOut)
    ));
}

#[test]
fn acceptance_reciprocal_notes_cannot_hide_a_longer_cycle() {
    let mut entries = fixture(2);
    for n in 1..=2 {
        set_slide(&mut entries, n, &slide(""));
    }
    add_notes(&mut entries, 1, "ppt/notes/n.xml", &notes_doc(""));
    entries
        .iter_mut()
        .find(|(n, _)| n == "ppt/notes/_rels/n.xml.rels")
        .unwrap()
        .1 = fixtures::rels(&[
        ("slide", SLIDE_REL, "../slides/s1.xml"),
        ("next", HYPERLINK, "../slides/s2.xml"),
    ]);
    entries.push((
        "ppt/slides/_rels/s2.xml.rels".into(),
        fixtures::rels(&[("next", HYPERLINK, "s1.xml")]),
    ));
    assert_eq!(inspect(&entries), Err(OfficeError::RelationshipCycle));
}

#[test]
fn acceptance_hidden_slide_cannot_share_another_slides_notes() {
    let mut entries = fixture(2);
    set_slide(&mut entries, 1, &slide(""));
    set_slide(
        &mut entries,
        2,
        &slide("").replace("<p:sld ", "<p:sld show='0' "),
    );
    add_notes(&mut entries, 1, "ppt/notes/n.xml", &notes_doc(""));
    entries.push((
        "ppt/slides/_rels/s2.xml.rels".into(),
        fixtures::rels(&[("notes", NOTES_SLIDE_REL, "../notes/n.xml")]),
    ));
    assert!(inspect(&entries).is_err());
}

#[test]
fn acceptance_reciprocal_notes_still_charge_relationship_depth() {
    let mut entries = fixture(1);
    set_slide(&mut entries, 1, &slide(""));
    add_notes(&mut entries, 1, "ppt/notes/n.xml", &notes_doc(""));
    let mut budget = ResourceBudget::default();
    budget.limits.max_relationship_depth = 2;
    assert_eq!(
        inspect_with_budget(&entries, &budget),
        Err(OfficeError::Limit)
    );
    budget.limits.max_relationship_depth = 3;
    assert!(inspect_with_budget(&entries, &budget).is_ok());
}

#[test]
fn acceptance_slide_and_notes_require_a_common_shape_tree() {
    for notes in [false, true] {
        let mut entries = fixture(1);
        set_slide(&mut entries, 1, &slide(""));
        if notes {
            add_notes(
                &mut entries,
                1,
                "ppt/notes/n.xml",
                &format!("<p:notes xmlns:p='{P}'/>"),
            );
        } else {
            set_slide(&mut entries, 1, &format!("<p:sld xmlns:p='{P}'/>"));
        }
        assert_eq!(inspect(&entries), Err(OfficeError::Xml), "notes={notes}");
    }
}

#[test]
fn acceptance_publication_has_exact_metadata_limits_and_late_cancellation() {
    let mut entries = fixture(2);
    set_slide(
        &mut entries,
        1,
        &slide(&shape(
            2,
            "",
            "",
            &format!("{}{}", paragraph("first"), paragraph("second")),
        )),
    );
    set_slide(&mut entries, 2, &slide(""));
    add_notes(
        &mut entries,
        1,
        "ppt/notes/n.xml",
        &notes_doc(&shape(2, "", "<p:ph type='body'/>", &paragraph("note"))),
    );
    let data = fixtures::stored(&entries);
    let b = ResourceBudget::default();
    let c = Cancellation::default();
    let staged = || extract(&data, &b, &c).unwrap();
    let start = std::time::Instant::now();
    let (slides, segments, _, _) = publish(staged(), &b, &c, start).unwrap();
    let metadata = slides
        .0
        .iter()
        .map(|s| {
            (std::mem::size_of::<crate::PresentationSlideMetadata>()
                + s.package_part.len()
                + s.notes_part.as_ref().map_or(0, String::len)) as u64
        })
        .sum::<u64>()
        + segments
            .iter()
            .map(|s| {
                let ancestors = match &s.location {
                    crate::SourceLocation::PresentationText { ancestors, .. } => ancestors,
                    _ => panic!("expected text location"),
                };
                (std::mem::size_of::<crate::SourceLocation>() + ancestors.len() * 4) as u64
            })
            .sum::<u64>();
    let mut exact = b.clone();
    exact.limits.max_decoded_text_bytes = metadata;
    assert!(publish(staged(), &exact, &c, start).is_ok());
    exact.limits.max_decoded_text_bytes -= 1;
    assert!(matches!(
        publish(staged(), &exact, &c, start),
        Err(OfficeError::Limit)
    ));
    let cancelled = Cancellation::default();
    let trigger = cancelled.clone();
    let steps = std::rc::Rc::new(std::cell::Cell::new(0));
    let seen = steps.clone();
    PUBLISH_STEP.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move || {
            seen.set(seen.get() + 1);
            // Slide + root + text shape + first paragraph have already passed.
            if seen.get() == 5 {
                trigger.cancel();
            }
        }))
    });
    let outcome = publish(staged(), &b, &cancelled, start);
    PUBLISH_STEP.with(|hook| *hook.borrow_mut() = None);
    assert_eq!(steps.get(), 5);
    assert!(matches!(outcome, Err(OfficeError::Cancelled)));
}

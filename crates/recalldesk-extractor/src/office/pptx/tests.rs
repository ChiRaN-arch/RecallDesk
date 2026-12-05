use super::super::tests::fixtures;
use super::*;

pub(super) type Entries = Vec<(String, Vec<u8>)>;
pub(super) fn fixture(count: u32) -> Entries {
    let mut entries = fixtures::parts("pptx");
    let mut declarations = String::new();
    let mut overrides = String::new();
    let mut relationships = Vec::new();
    for n in 1..=count {
        declarations.push_str(&format!("<p:sldId id='{}' r:id='r{n}'/>", 255 + n));
        overrides.push_str(&format!(
            "<Override PartName='/ppt/slides/s{n}.xml' ContentType='{SLIDE}'/>"
        ));
        relationships.push((format!("r{n}"), format!("slides/s{n}.xml")));
        entries.push((
            format!("ppt/slides/s{n}.xml"),
            format!("<p:sld xmlns:p='{P}'/>").into_bytes(),
        ));
    }
    entries[0].1 = String::from_utf8(entries[0].1.clone())
        .unwrap()
        .replace("</Types>", &format!("{overrides}</Types>"))
        .into_bytes();
    entries[2].1 = format!(
        "<p:presentation xmlns:p='{P}' xmlns:r='{R}'><p:sldIdLst>{declarations}</p:sldIdLst></p:presentation>"
    ).into_bytes();
    entries.push((
        "ppt/_rels/presentation.xml.rels".into(),
        fixtures::rels(
            &relationships
                .iter()
                .map(|(id, target)| (id.as_str(), SLIDE_REL, target.as_str()))
                .collect::<Vec<_>>(),
        ),
    ));
    entries
}
fn replace(entries: &mut Entries, name: &str, from: &str, to: &str) {
    let data = &mut entries.iter_mut().find(|(n, _)| n == name).unwrap().1;
    let text = String::from_utf8(data.clone()).unwrap();
    assert!(text.contains(from), "{from}");
    *data = text.replace(from, to).into_bytes();
}
fn inspect(entries: &Entries) -> Result<Presentation> {
    discover(
        &fixtures::stored(entries),
        &ResourceBudget::default(),
        &Cancellation::default(),
    )
}

#[test]
fn single_and_empty_presentations() {
    let result = inspect(&fixture(1)).unwrap();
    assert_eq!(result.part, "ppt/presentation.xml");
    assert_eq!(
        result.slides,
        vec![Slide {
            ordinal: 1,
            slide_id: 256,
            relationship_id: "r1".into(),
            part: "ppt/slides/s1.xml".into(),
            visibility: Visibility::Visible,
        }]
    );
    assert!(inspect(&fixture(0)).unwrap().slides.is_empty());
    let mut entries = fixtures::parts("pptx");
    assert!(inspect(&entries).unwrap().slides.is_empty());
    entries[2].1 =
        format!("<p:presentation xmlns:p='{P}'><p:sldIdLst/></p:presentation>").into_bytes();
    assert!(inspect(&entries).unwrap().slides.is_empty());
}

#[test]
fn presentation_order_wins_over_names_relationships_zip_and_compression() {
    let mut entries = fixture(3);
    replace(
        &mut entries,
        "ppt/presentation.xml",
        "<p:sldId id='256' r:id='r1'/><p:sldId id='257' r:id='r2'/><p:sldId id='258' r:id='r3'/>",
        "<p:sldId id='258' r:id='r3'/><p:sldId id='256' r:id='r1'/><p:sldId id='257' r:id='r2'/>",
    );
    let result = inspect(&entries).unwrap();
    assert_eq!(
        result
            .slides
            .iter()
            .map(|s| (s.ordinal, s.slide_id, s.part.as_str()))
            .collect::<Vec<_>>(),
        [
            (1, 258, "ppt/slides/s3.xml"),
            (2, 256, "ppt/slides/s1.xml"),
            (3, 257, "ppt/slides/s2.xml")
        ]
    );
    for _ in 0..entries.len() {
        entries.rotate_left(1);
        assert_eq!(inspect(&entries).unwrap(), result);
    }
    entries.reverse();
    assert_eq!(
        discover(
            &fixtures::deflated(&entries),
            &ResourceBudget::default(),
            &Cancellation::default()
        )
        .unwrap(),
        result
    );
}

#[test]
fn nonstandard_main_and_slide_paths_use_relationship_resolution() {
    let mut entries = fixture(1);
    for name in ["[Content_Types].xml", "_rels/.rels"] {
        replace(
            &mut entries,
            name,
            "ppt/presentation.xml",
            "custom/deck.xml",
        );
    }
    replace(
        &mut entries,
        "[Content_Types].xml",
        "ppt/slides/s1.xml",
        "data/first.xml",
    );
    replace(
        &mut entries,
        "ppt/_rels/presentation.xml.rels",
        "slides/s1.xml",
        "../data/f%69rst.xml",
    );
    for (name, _) in &mut entries {
        *name = match name.as_str() {
            "ppt/presentation.xml" => "custom/deck.xml".into(),
            "ppt/_rels/presentation.xml.rels" => "custom/_rels/deck.xml.rels".into(),
            "ppt/slides/s1.xml" => "data/first.xml".into(),
            _ => name.clone(),
        };
    }
    let result = inspect(&entries).unwrap();
    assert_eq!(result.part, "custom/deck.xml");
    assert_eq!(result.slides[0].part, "data/first.xml");
}

#[test]
fn visibility_defaults_booleans_and_original_ordinal_eligibility() {
    for (value, expected) in [
        ("true", Visibility::Visible),
        ("1", Visibility::Visible),
        ("false", Visibility::Hidden),
        ("0", Visibility::Hidden),
    ] {
        let mut entries = fixture(3);
        replace(
            &mut entries,
            "ppt/slides/s2.xml",
            "<p:sld ",
            &format!("<p:sld show='{value}' "),
        );
        let result = inspect(&entries).unwrap();
        assert_eq!(result.slides[1].visibility, expected);
        assert_eq!(result.slides[1].ordinal, 2);
        let ordinals = result
            .eligible_slides()
            .map(|s| s.ordinal)
            .collect::<Vec<_>>();
        assert_eq!(
            ordinals,
            if expected == Visibility::Hidden {
                vec![1, 3]
            } else {
                vec![1, 2, 3]
            }
        );
    }
}

#[test]
fn invalid_or_ambiguous_visibility_fails_even_on_hidden_slides() {
    for attributes in [
        "show='False'",
        "show='yes'",
        "show=''",
        "show=' 0 '",
        "show='1' show='0'",
        "p:show='false'",
        "hidden='true'",
        "show='0' showMasterSp='invalid'",
        "xmlns:x='urn:foreign' x:show='false'",
        "xmlns:x='urn:foreign' show='0' x:show='1'",
    ] {
        let mut entries = fixture(1);
        replace(
            &mut entries,
            "ppt/slides/s1.xml",
            "<p:sld ",
            &format!("<p:sld {attributes} "),
        );
        assert!(inspect(&entries).is_err(), "{attributes}");
    }
    let mut entries = fixture(1);
    replace(
        &mut entries,
        "ppt/presentation.xml",
        "id='256'",
        "id='256' show='0'",
    );
    assert!(inspect(&entries).is_err());
}

#[test]
fn duplicate_invalid_and_nonleaf_declarations_fail() {
    for (from, to) in [
        ("id='257'", "id='256'"),
        ("r:id='r2'", "r:id='r1'"),
        ("id='256'", "id='255'"),
        ("id='256'", "id='2147483648'"),
        ("id='256'", "id='4294967296'"),
        ("id='256'", "id='-1'"),
        ("id='256'", "id=''"),
        ("r:id='r1'", "r:id=''"),
        ("r:id='r1'", "r:id='r 1'"),
        ("r:id='r1'", "id2='r1'"),
        ("<p:sldIdLst>", "<p:sldIdLst/><p:sldIdLst>"),
        ("</p:presentation>", "<p:custShowLst/></p:presentation>"),
        (
            "<p:sldId id='256' r:id='r1'/>",
            "<p:sldId id='256' r:id='r1'><p:sldId/></p:sldId>",
        ),
    ] {
        let mut entries = fixture(2);
        replace(&mut entries, "ppt/presentation.xml", from, to);
        assert!(inspect(&entries).is_err(), "{to}");
    }
}

#[test]
fn missing_duplicate_external_wrong_role_and_aliased_targets_fail() {
    for (name, from, to) in [
        ("ppt/presentation.xml", "r:id='r1'", "r:id='missing'"),
        (
            "ppt/_rels/presentation.xml.rels",
            "slides/s1.xml",
            "missing.xml",
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            "slides/s2.xml",
            "slides/s1.xml",
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            "slides/s2.xml",
            "slides/s%31.xml",
        ),
        ("ppt/_rels/presentation.xml.rels", "Id=\"r2\"", "Id=\"r1\""),
        ("ppt/_rels/presentation.xml.rels", SLIDE_REL, "urn:wrong"),
        (
            "ppt/_rels/presentation.xml.rels",
            "Target=",
            "TargetMode='External' Target=",
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            "slides/s1.xml",
            "../../outside.xml",
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            "slides/s1.xml",
            "slides/../slides/s1.xml?query",
        ),
    ] {
        let mut entries = fixture(2);
        replace(&mut entries, name, from, to);
        assert!(inspect(&entries).is_err(), "{name}: {to}");
    }
}

#[test]
fn main_and_slide_types_roots_and_namespaces_are_checked() {
    for (name, from, to) in [
        ("[Content_Types].xml", PRESENTATION, "application/xml"),
        ("[Content_Types].xml", SLIDE, "application/xml"),
        ("ppt/presentation.xml", P, "urn:wrong"),
        ("ppt/slides/s1.xml", P, "urn:wrong"),
        ("ppt/presentation.xml", "p:presentation", "p:wrong"),
        ("ppt/slides/s1.xml", "p:sld", "p:wrong"),
    ] {
        let mut entries = fixture(1);
        replace(&mut entries, name, from, to);
        assert!(inspect(&entries).is_err(), "{name}: {to}");
    }
    assert_eq!(
        inspect(&fixtures::parts("xlsx")),
        Err(OfficeError::Unsupported)
    );
}

#[test]
fn slide_subtrees_are_validated_xml_but_never_extracted() {
    let mut entries = fixture(1);
    replace(
        &mut entries,
        "ppt/slides/s1.xml",
        "/>",
        "><p:cSld name='not a title'><p:spTree/></p:cSld></p:sld>",
    );
    let result = inspect(&entries).unwrap();
    assert_eq!(result.slides[0].part, "ppt/slides/s1.xml");
    assert_eq!(result.slides[0].visibility, Visibility::Visible);
}

#[test]
fn count_metadata_and_identifier_admission_are_bounded() {
    let data = fixtures::stored(&fixture(2));
    let mut budget = ResourceBudget::default();
    budget.limits.max_document_pages = 1;
    assert_eq!(
        discover(&data, &budget, &Cancellation::default()),
        Err(OfficeError::Limit)
    );
    let mut entries = fixture(1);
    replace(
        &mut entries,
        "ppt/presentation.xml",
        "r:id='r1'",
        &format!("r:id='{}'", "x".repeat(1025)),
    );
    assert!(inspect(&entries).is_err());
    let entries = fixture(1);
    let budget = ResourceBudget::default();
    let cancel = Cancellation::default();
    let mut work = Work::new(&budget, &cancel).unwrap();
    let mut retained = budget.limits.max_decoded_text_bytes - 1;
    assert_eq!(
        declarations(&entries[2].1, &mut work, &mut retained),
        Err(OfficeError::Limit)
    );
}

#[test]
fn cumulative_reads_and_xml_limits_use_the_original_context() {
    let entries = fixture(2);
    let data = fixtures::stored(&entries);
    let budget = ResourceBudget::default();
    let cancel = Cancellation::default();
    let mut work = Work::new(&budget, &cancel).unwrap();
    let mut package = Package::open(&data, &mut work).unwrap();
    let info = identify_package_with_xml(&mut package, &mut work, |_, _| Ok(())).unwrap();
    let before = (work.decompressed, work.xml_bytes);
    let result = discover_identified(&mut package, &mut work, &info).unwrap();
    let whole: u64 = entries.iter().map(|(_, bytes)| bytes.len() as u64).sum();
    let selected: u64 = entries
        .iter()
        .filter(|(name, _)| name == &result.part || result.slides.iter().any(|s| &s.part == name))
        .map(|(_, bytes)| bytes.len() as u64)
        .sum();
    assert_eq!(before, (whole, whole));
    assert_eq!(
        (work.decompressed, work.xml_bytes),
        (whole + selected, whole + selected)
    );
    let mut exact = budget.clone();
    exact.limits.max_decompressed_bytes = work.decompressed;
    exact.limits.max_xml_events = work.xml_events;
    exact.limits.max_decoded_text_bytes = work.xml_text;
    assert!(discover(&data, &exact, &cancel).is_ok());
    for field in 0..3 {
        let mut limited = exact.clone();
        match field {
            0 => limited.limits.max_decompressed_bytes -= 1,
            1 => limited.limits.max_xml_events -= 1,
            _ => limited.limits.max_decoded_text_bytes -= 1,
        }
        assert_eq!(discover(&data, &limited, &cancel), Err(OfficeError::Limit));
    }
    // Retained package is still usable and further reads charge the same Work.
    package.read(&result.slides[0].part, &mut work).unwrap();
    assert!(work.decompressed > whole + selected);
}

#[test]
fn cancellation_deadline_and_late_failure_return_only_errors() {
    let entries = fixture(3);
    let data = fixtures::stored(&entries);
    let budget = ResourceBudget::default();
    let cancel = Cancellation::default();
    cancel.cancel();
    assert_eq!(
        discover(&data, &budget, &cancel),
        Err(OfficeError::Cancelled)
    );
    let cancel = Cancellation::default();
    let mut work = Work::new(&budget, &cancel).unwrap();
    let mut package = Package::open(&data, &mut work).unwrap();
    work.started = std::time::Instant::now() - budget.limits.parsing_duration;
    assert_eq!(
        discover_package(&mut package, &mut work),
        Err(OfficeError::TimedOut)
    );
    let trigger = cancel.clone();
    let steps = std::rc::Rc::new(std::cell::Cell::new(0));
    let seen = steps.clone();
    DISCOVERY_STEP.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move || {
            seen.set(seen.get() + 1);
            if seen.get() == 2 {
                trigger.cancel();
            }
        }))
    });
    let outcome = discover(&data, &budget, &cancel);
    DISCOVERY_STEP.with(|hook| *hook.borrow_mut() = None);
    assert_eq!(steps.get(), 2);
    assert_eq!(outcome, Err(OfficeError::Cancelled));
    let mut entries = fixture(3);
    replace(&mut entries, "ppt/slides/s3.xml", "p:sld", "p:wrong");
    assert_eq!(inspect(&entries), Err(OfficeError::Unsupported));
    let mut entries = fixture(3);
    entries.push(("z-bad.xml".into(), b"<broken>".to_vec()));
    assert_eq!(inspect(&entries), Err(OfficeError::Xml));
}

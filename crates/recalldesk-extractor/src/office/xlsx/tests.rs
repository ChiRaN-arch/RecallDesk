use super::super::tests::fixtures;
use super::*;
pub(super) type Entries = Vec<(String, Vec<u8>)>;

pub(super) fn fixture(count: u32) -> Entries {
    let mut entries = fixtures::parts("xlsx");
    let mut sheets = String::new();
    let mut overrides = String::new();
    let mut rels = Vec::new();
    for n in 1..=count {
        sheets.push_str(&format!(
            "<s:sheet name='Sheet{n}' sheetId='{n}' r:id='r{n}'/>"
        ));
        overrides.push_str(&format!(
            "<Override PartName='/xl/worksheets/s{n}.xml' ContentType='{WORKSHEET}'/>"
        ));
        rels.push((format!("r{n}"), format!("worksheets/s{n}.xml")));
        entries.push((
            format!("xl/worksheets/s{n}.xml"),
            format!("<s:worksheet xmlns:s='{S}'/>").into_bytes(),
        ));
    }
    entries[2].1 = format!(
        "<s:workbook xmlns:s='{S}' xmlns:r='{R}'><s:sheets>{sheets}</s:sheets></s:workbook>"
    )
    .into_bytes();
    entries[0].1 = String::from_utf8(entries[0].1.clone())
        .unwrap()
        .replace("</Types>", &format!("{overrides}</Types>"))
        .into_bytes();
    entries.push((
        "xl/_rels/workbook.xml.rels".into(),
        fixtures::rels(
            &rels
                .iter()
                .map(|(id, target)| (id.as_str(), WORKSHEET_REL, target.as_str()))
                .collect::<Vec<_>>(),
        ),
    ));
    entries
}
pub(super) fn replace(entries: &mut Entries, name: &str, from: &str, to: &str) {
    let data = &mut entries.iter_mut().find(|(n, _)| n == name).unwrap().1;
    let old = String::from_utf8(data.clone()).unwrap();
    assert!(old.contains(from), "{from}");
    *data = old.replace(from, to).into_bytes();
}
fn inspect(entries: &Entries) -> Result<Workbook> {
    discover(
        &fixtures::stored(entries),
        &ResourceBudget::default(),
        &Cancellation::default(),
    )
}

#[test]
fn single_sheet_discovery() {
    let result = inspect(&fixture(1)).unwrap();
    assert_eq!(result.part, "xl/workbook.xml");
    assert_eq!(
        result.worksheets,
        vec![Worksheet {
            ordinal: 1,
            name: "Sheet1".into(),
            sheet_id: 1,
            relationship_id: "r1".into(),
            visibility: Visibility::Visible,
            part: "xl/worksheets/s1.xml".into()
        }]
    );
}

#[test]
fn workbook_order_unicode_names_and_visibility() {
    let mut entries = fixture(3);
    replace(
        &mut entries,
        "xl/workbook.xml",
        "name='Sheet1' sheetId='1'",
        "name='財務😀' sheetId='40' state='hidden'",
    );
    replace(
        &mut entries,
        "xl/workbook.xml",
        "name='Sheet2'",
        "name='Résumé' state='veryHidden'",
    );
    replace(
        &mut entries,
        "xl/workbook.xml",
        "name='Sheet3'",
        "name='Visible' state='visible'",
    );
    let result = inspect(&entries).unwrap();
    assert_eq!(
        result
            .worksheets
            .iter()
            .map(|s| (s.ordinal, s.name.as_str(), s.sheet_id, s.visibility))
            .collect::<Vec<_>>(),
        [
            (1, "財務😀", 40, Visibility::Hidden),
            (2, "Résumé", 2, Visibility::VeryHidden),
            (3, "Visible", 3, Visibility::Visible)
        ]
    );
}

#[test]
fn nonstandard_paths_use_validated_relationships() {
    let mut entries = fixture(1);
    replace(
        &mut entries,
        "[Content_Types].xml",
        "xl/workbook.xml",
        "custom/book.xml",
    );
    replace(
        &mut entries,
        "[Content_Types].xml",
        "xl/worksheets/s1.xml",
        "data/first.xml",
    );
    replace(
        &mut entries,
        "_rels/.rels",
        "xl/workbook.xml",
        "custom/book.xml",
    );
    replace(
        &mut entries,
        "xl/_rels/workbook.xml.rels",
        "worksheets/s1.xml",
        "../data/first.xml",
    );
    for (name, _) in &mut entries {
        *name = match name.as_str() {
            "xl/workbook.xml" => "custom/book.xml".into(),
            "xl/_rels/workbook.xml.rels" => "custom/_rels/book.xml.rels".into(),
            "xl/worksheets/s1.xml" => "data/first.xml".into(),
            _ => name.clone(),
        };
    }
    let result = inspect(&entries).unwrap();
    assert_eq!(result.part, "custom/book.xml");
    assert_eq!(result.worksheets[0].part, "data/first.xml");
}

#[test]
fn missing_incompatible_and_conflicting_relationships_fail() {
    for (entry, from, to) in [
        ("xl/workbook.xml", "r:id='r1'", "r:id='missing'"),
        (
            "xl/_rels/workbook.xml.rels",
            WORKSHEET_REL,
            "urn:chartsheet",
        ),
        (
            "xl/_rels/workbook.xml.rels",
            "worksheets/s1.xml",
            "missing.xml",
        ),
        (
            "xl/_rels/workbook.xml.rels",
            "worksheets/s2.xml",
            "worksheets/s1.xml",
        ),
    ] {
        let mut entries = fixture(2);
        replace(&mut entries, entry, from, to);
        assert!(inspect(&entries).is_err(), "{entry}: {to}");
    }
}

#[test]
fn duplicate_ids_names_and_relationship_ids_fail() {
    for (from, to) in [
        ("sheetId='2'", "sheetId='1'"),
        ("name='Sheet2'", "name='sHEET1'"),
        ("r:id='r2'", "r:id='r1'"),
    ] {
        let mut entries = fixture(2);
        replace(&mut entries, "xl/workbook.xml", from, to);
        assert_eq!(inspect(&entries), Err(OfficeError::Xml));
    }
    let mut entries = fixture(2);
    replace(&mut entries, "xl/workbook.xml", "Sheet1", "Straße");
    replace(&mut entries, "xl/workbook.xml", "Sheet2", "STRASSE");
    assert_eq!(inspect(&entries), Err(OfficeError::Xml));
}

#[test]
fn external_relationships_are_never_followed() {
    let mut entries = fixture(1);
    replace(
        &mut entries,
        "xl/_rels/workbook.xml.rels",
        "Target=",
        "TargetMode='External' Target=",
    );
    assert_eq!(inspect(&entries), Err(OfficeError::Unsupported));
}

#[test]
fn content_types_roots_and_namespaces_are_checked() {
    for (entry, from, to) in [
        ("[Content_Types].xml", WORKBOOK, "application/xml"),
        ("[Content_Types].xml", WORKSHEET, "application/xml"),
        ("xl/workbook.xml", S, "urn:wrong"),
        ("xl/worksheets/s1.xml", S, "urn:wrong"),
        ("xl/worksheets/s1.xml", "s:worksheet", "s:chartsheet"),
    ] {
        let mut entries = fixture(1);
        replace(&mut entries, entry, from, to);
        assert!(inspect(&entries).is_err(), "{entry}: {to}");
    }
}

#[test]
fn malformed_declarations_and_unsupported_structures_fail() {
    for (from, to) in [
        ("name='Sheet1'", "name=''"),
        ("name='Sheet1'", "name='Bad/Name'"),
        ("sheetId='1'", "sheetId='0'"),
        ("sheetId='1'", "sheetId='4294967296'"),
        ("sheetId='1'", "sheetId='+1'"),
        ("r:id='r1'", "r:id=''"),
        ("r:id='r1'", "r:id='r 1'"),
        ("name='Sheet1'", "name='Sheet1' state='invalid'"),
        ("<s:sheets>", "<s:sheets/><s:sheets>"),
        ("</s:workbook>", "<s:definedNames/></s:workbook>"),
    ] {
        let mut entries = fixture(1);
        replace(&mut entries, "xl/workbook.xml", from, to);
        assert!(inspect(&entries).is_err(), "{to}");
    }
    let mut entries = fixture(1);
    replace(&mut entries, "xl/workbook.xml", "Sheet1", &"😀".repeat(16));
    assert!(inspect(&entries).is_err());
    assert!(inspect(&fixture(0)).is_err());
}

#[test]
fn archive_order_and_compression_do_not_change_discovery() {
    let mut entries = fixture(3);
    let expected = inspect(&entries).unwrap();
    for _ in 0..entries.len() {
        entries.rotate_left(1);
        assert_eq!(inspect(&entries).unwrap(), expected);
    }
    entries.reverse();
    assert_eq!(
        discover(
            &fixtures::deflated(&entries),
            &ResourceBudget::default(),
            &Cancellation::default()
        )
        .unwrap(),
        expected
    );
}

#[test]
fn worksheet_counts_metadata_and_identifier_lengths_are_bounded() {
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
        "xl/workbook.xml",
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
fn cancellation_and_deadline_return_only_errors() {
    let entries = fixture(1);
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
}

#[test]
fn late_validation_failure_does_not_return_staged_metadata() {
    let mut entries = fixture(2);
    replace(
        &mut entries,
        "xl/worksheets/s2.xml",
        "s:worksheet",
        "s:wrong",
    );
    assert_eq!(inspect(&entries), Err(OfficeError::Unsupported));
    let mut entries = fixture(2);
    entries.push(("z-bad.xml".into(), b"<broken>".to_vec()));
    assert_eq!(inspect(&entries), Err(OfficeError::Xml));
}

#[test]
fn selected_reads_and_xml_processing_use_cumulative_work() {
    let entries = fixture(2);
    let data = fixtures::stored(&entries);
    let budget = ResourceBudget::default();
    let cancel = Cancellation::default();
    let mut work = Work::new(&budget, &cancel).unwrap();
    let mut package = Package::open(&data, &mut work).unwrap();
    let result = discover_package(&mut package, &mut work).unwrap();
    let validation_bytes: u64 = entries.iter().map(|(_, data)| data.len() as u64).sum();
    let selected_bytes: u64 = entries
        .iter()
        .filter(|(name, _)| {
            name == &result.part || result.worksheets.iter().any(|s| &s.part == name)
        })
        .map(|(_, data)| data.len() as u64)
        .sum();
    assert_eq!(work.decompressed, validation_bytes + selected_bytes);
    assert_eq!(work.xml_bytes, validation_bytes + selected_bytes);
    let mut exact = budget.clone();
    exact.limits.max_decompressed_bytes = work.decompressed;
    exact.limits.max_xml_events = work.xml_events;
    exact.limits.max_decoded_text_bytes = work.xml_text;
    assert!(discover(&data, &exact, &cancel).is_ok());
    exact.limits.max_decompressed_bytes -= 1;
    assert_eq!(discover(&data, &exact, &cancel), Err(OfficeError::Limit));
}

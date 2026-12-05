use super::super::super::tests::fixtures;
use super::super::tests::{Entries, fixture, replace};
use super::*;

pub(super) fn sheet(entries: &mut Entries, n: u32, body: &str) {
    let target = format!("xl/worksheets/s{n}.xml");
    let data = &mut entries
        .iter_mut()
        .find(|(name, _)| name == &target)
        .unwrap()
        .1;
    *data = format!("<s:worksheet xmlns:s='{S}'>{body}</s:worksheet>").into_bytes();
}
fn sst(entries: &mut Entries, body: &str) {
    replace(
        entries,
        "[Content_Types].xml",
        "</Types>",
        &format!("<Override PartName='/custom/text.xml' ContentType='{SST_TYPE}'/></Types>"),
    );
    replace(
        entries,
        "xl/_rels/workbook.xml.rels",
        "</Relationships>",
        &format!(
            "<Relationship Id='strings' Type='{SST_REL}' Target='../custom/text.xml'/></Relationships>"
        ),
    );
    entries.push((
        "custom/text.xml".into(),
        format!("<s:sst xmlns:s='{S}' count='4294967295' uniqueCount='4294967295'>{body}</s:sst>")
            .into_bytes(),
    ));
}
pub(super) fn run(entries: &Entries) -> Result<ExtractedWorkbook> {
    extract(
        &fixtures::stored(entries),
        &ResourceBudget::default(),
        &Cancellation::default(),
    )
}

#[test]
fn shared_rich_inline_numeric_empty_and_workbook_order() {
    let mut entries = fixture(2);
    sst(
        &mut entries,
        "<s:si><s:t xml:space='preserve'> α </s:t></s:si><s:si><s:r><s:rPr><s:b/></s:rPr><s:t>中</s:t></s:r><s:r><s:t> text </s:t></s:r><s:rPh sb='0' eb='1'><s:t>PHONETIC SECRET</s:t></s:rPh><s:phoneticPr fontId='0'/></s:si>",
    );
    sheet(
        &mut entries,
        1,
        "<s:sheetData><s:row r='1'><s:c r='A1' t='s'><s:v>0</s:v></s:c><s:c r='B1' t='s'><s:v>1</s:v></s:c><s:c r='C1' t='inlineStr'><s:is><s:r><s:t> inline </s:t></s:r></s:is></s:c><s:c r='D1'><s:v>-1.20E+3</s:v></s:c><s:c r='E1'/></s:row></s:sheetData>",
    );
    sheet(
        &mut entries,
        2,
        "<s:sheetData><s:row r='2'><s:c r='A2' t='s'><s:v>0</s:v></s:c></s:row></s:sheetData>",
    );
    let result = run(&entries).unwrap();
    assert_eq!(result.worksheets.len(), 2);
    let cells = &result.worksheets[0].cells;
    assert_eq!(
        cells.iter().map(|c| c.text.as_deref()).collect::<Vec<_>>(),
        [
            Some(" α "),
            Some("中 text "),
            Some(" inline "),
            Some("-1.20E+3"),
            None
        ]
    );
    assert_eq!(cells[0].kind, ValueKind::SharedString);
    assert_eq!(cells[2].kind, ValueKind::InlineString);
    assert_eq!(cells[3].kind, ValueKind::Number);
    assert_eq!(cells[4].kind, ValueKind::Empty);
    assert_eq!(result.worksheets[1].identity.ordinal, 2);
    assert_eq!(result.cell_count, 6);
    assert_eq!(
        result.output_bytes,
        result
            .worksheets
            .iter()
            .flat_map(|s| &s.cells)
            .filter_map(|c| c.text.as_ref())
            .map(|s| s.len() as u64)
            .sum::<u64>()
    );
    entries.reverse();
    assert_eq!(run(&entries).unwrap(), result);
}

#[test]
fn sparse_coordinates_and_maximum_bounds_use_no_dense_arrays() {
    let mut entries = fixture(1);
    sheet(
        &mut entries,
        1,
        "<s:dimension ref='A1:XFD1048576'/><s:sheetData><s:row r='1048576'><s:c r='XFD1048576'><s:v>1</s:v></s:c></s:row></s:sheetData>",
    );
    let result = run(&entries).unwrap();
    assert_eq!(
        (
            result.worksheets[0].cells[0].row,
            result.worksheets[0].cells[0].column
        ),
        (MAX_ROW, MAX_COL)
    );
    for bad in [
        "A0",
        "A1048577",
        "XFE1",
        "a1",
        "A01",
        "$A$1",
        "1A",
        "AAAA1",
        "A4294967296",
    ] {
        assert!(coordinate(bad).is_err(), "{bad}");
    }
}

#[test]
fn duplicate_coordinates_contradictory_rows_and_structures_fail() {
    for cells in [
        "<s:c r='A1'/><s:c r='A1'/>",
        "<s:c r='B1'/><s:c r='A1'/>",
        "<s:c r='A2'/>",
        "<s:c r='A1'><s:v>1</s:v><s:v>2</s:v></s:c>",
        "<s:c r='A1' t='inlineStr'><s:v>1</s:v></s:c>",
        "<s:c r='A1'><s:is><s:t>bad</s:t></s:is></s:c>",
    ] {
        let mut entries = fixture(1);
        sheet(
            &mut entries,
            1,
            &format!("<s:sheetData><s:row r='1'>{cells}</s:row></s:sheetData>"),
        );
        assert!(run(&entries).is_err(), "{cells}");
    }
}

#[test]
fn visibility_filters_sheets_rows_columns_and_unreferenced_strings() {
    let mut entries = fixture(3);
    replace(
        &mut entries,
        "xl/workbook.xml",
        "name='Sheet2'",
        "name='Sheet2' state='hidden'",
    );
    replace(
        &mut entries,
        "xl/workbook.xml",
        "name='Sheet3'",
        "name='Sheet3' state='veryHidden'",
    );
    sst(
        &mut entries,
        "<s:si><s:t>SECRET</s:t></s:si><s:si><s:t>visible</s:t></s:si>",
    );
    sheet(
        &mut entries,
        1,
        "<s:cols><s:col min='2' max='10' hidden='true'/></s:cols><s:sheetData><s:row r='1' hidden='1'><s:c r='A1' t='s'><s:v>0</s:v></s:c></s:row><s:row r='2'><s:c r='A2' t='s'><s:v>1</s:v></s:c><s:c r='B2' t='s'><s:v>0</s:v></s:c></s:row></s:sheetData>",
    );
    for n in [2, 3] {
        sheet(
            &mut entries,
            n,
            "<s:sheetData><s:row r='1'><s:c r='A1' t='s'><s:v>0</s:v></s:c></s:row></s:sheetData>",
        );
    }
    let result = run(&entries).unwrap();
    assert_eq!(result.worksheets.len(), 1);
    assert_eq!(result.worksheets[0].cells.len(), 1);
    assert_eq!(
        result.worksheets[0].cells[0].text.as_deref(),
        Some("visible")
    );
    assert_eq!(result.output_bytes, 7);
}

#[test]
fn ambiguous_visibility_and_unsupported_types_fail_closed() {
    for body in [
        "<s:sheetFormatPr zeroHeight='1'/>",
        "<s:cols><s:col min='1' max='2' hidden='1'/><s:col min='2' max='3'/></s:cols>",
        "<s:sheetData><s:row r='1' hidden='maybe'/></s:sheetData>",
        "<s:sheetData><s:row r='1' outlineLevel='1'/></s:sheetData>",
    ] {
        let mut entries = fixture(1);
        sheet(&mut entries, 1, body);
        assert!(run(&entries).is_err());
    }
    for kind in ["unknown", "other"] {
        let mut entries = fixture(1);
        sheet(
            &mut entries,
            1,
            &format!(
                "<s:sheetData><s:row r='1'><s:c r='A1' t='{kind}'><s:v>1</s:v></s:c></s:row></s:sheetData>"
            ),
        );
        assert_eq!(run(&entries), Err(OfficeError::Unsupported));
    }
    let mut entries = fixture(1);
    sheet(
        &mut entries,
        1,
        "<s:sheetData><s:row r='1'><s:c r='A1'><s:f t='shared' si='0'>1+1</s:f><s:v>2</s:v></s:c></s:row></s:sheetData>",
    );
    assert_eq!(run(&entries), Err(OfficeError::Unsupported));
}

#[test]
fn missing_bad_shared_strings_and_references_fail() {
    for value in ["0", "-1", "1.0", "99999999999999999999"] {
        let mut entries = fixture(1);
        sheet(
            &mut entries,
            1,
            &format!(
                "<s:sheetData><s:row r='1'><s:c r='A1' t='s'><s:v>{value}</s:v></s:c></s:row></s:sheetData>"
            ),
        );
        assert!(run(&entries).is_err());
    }
    for body in [
        "<s:si><s:unknown/></s:si>",
        "<s:si><s:r/></s:si>",
        "<s:si><s:t>a</s:t><s:t>b</s:t></s:si>",
        "<s:si><s:t>a</s:t><s:r><s:t>b</s:t></s:r></s:si>",
    ] {
        let mut entries = fixture(1);
        sst(&mut entries, body);
        assert!(run(&entries).is_err(), "{body}");
    }
    let mut entries = fixture(1);
    sst(&mut entries, "<s:si><s:t>a</s:t></s:si>");
    sheet(
        &mut entries,
        1,
        "<s:sheetData><s:row r='1'><s:c r='A1' t='s'><s:v>1</s:v></s:c></s:row></s:sheetData>",
    );
    assert!(run(&entries).is_err());
    replace(&mut entries, "custom/text.xml", S, "urn:wrong");
    assert!(run(&entries).is_err());
}

#[test]
fn shared_strings_relationship_identity_and_type_are_validated() {
    for defect in 0..4 {
        let mut entries = fixture(1);
        sst(&mut entries, "<s:si><s:t>x</s:t></s:si>");
        match defect {
            0 => replace(
                &mut entries,
                "[Content_Types].xml",
                SST_TYPE,
                "application/xml",
            ),
            1 => replace(&mut entries, "custom/text.xml", "s:sst", "s:wrong"),
            2 => replace(
                &mut entries,
                "xl/_rels/workbook.xml.rels",
                "</Relationships>",
                &format!(
                    "<Relationship Id='duplicate' Type='{SST_REL}' Target='../custom/text.xml'/></Relationships>"
                ),
            ),
            _ => replace(
                &mut entries,
                "xl/_rels/workbook.xml.rels",
                "../custom/text.xml",
                "missing.xml",
            ),
        }
        assert!(run(&entries).is_err());
    }
}

#[test]
fn retained_strings_and_output_budgets_are_cumulative() {
    let mut entries = fixture(2);
    sst(
        &mut entries,
        &format!("<s:si><s:t>{}</s:t></s:si>", "x".repeat(600)),
    );
    for n in [1, 2] {
        sheet(
            &mut entries,
            n,
            "<s:sheetData><s:row r='1'><s:c r='A1' t='s'><s:v>0</s:v></s:c></s:row></s:sheetData>",
        );
    }
    let mut budget = ResourceBudget::default();
    budget.limits.max_output_text_bytes = 1200;
    let data = fixtures::stored(&entries);
    assert_eq!(
        extract(&data, &budget, &Cancellation::default())
            .unwrap()
            .output_bytes,
        1200
    );
    budget.limits.max_output_text_bytes = 1199;
    assert_eq!(
        extract(&data, &budget, &Cancellation::default()),
        Err(OfficeError::Limit)
    );
    budget = ResourceBudget::default();
    budget.limits.max_segments = 1;
    assert_eq!(
        extract(&data, &budget, &Cancellation::default()),
        Err(OfficeError::Limit)
    );
    let budget = ResourceBudget::default();
    let cancel = Cancellation::default();
    let mut work = Work::new(&budget, &cancel).unwrap();
    let mut package = Package::open(&data, &mut work).unwrap();
    let info = identify_package_with_xml(&mut package, &mut work, |_, _| Ok(())).unwrap();
    let mut totals = Totals {
        retained: budget.limits.max_decoded_text_bytes - 1,
        ..Totals::default()
    };
    assert_eq!(
        shared_strings(&mut package, &mut work, &info, &mut totals),
        Err(OfficeError::Limit)
    );
}

#[test]
fn cancellation_and_late_failure_release_no_staged_values() {
    let mut entries = fixture(2);
    sheet(
        &mut entries,
        1,
        "<s:sheetData><s:row r='1'><s:c r='A1'><s:v>2</s:v></s:c></s:row></s:sheetData>",
    );
    sheet(
        &mut entries,
        2,
        "<s:sheetData><s:row r='1'><s:c r='A1' t='unknown'><s:v>1</s:v></s:c></s:row></s:sheetData>",
    );
    assert_eq!(run(&entries), Err(OfficeError::Unsupported));
    let cancel = Cancellation::default();
    cancel.cancel();
    assert_eq!(
        extract(
            &fixtures::stored(&entries),
            &ResourceBudget::default(),
            &cancel
        ),
        Err(OfficeError::Cancelled)
    );
}

#[test]
fn cancellation_during_later_worksheet_discards_earlier_cells() {
    let mut entries = fixture(2);
    for n in [1, 2] {
        sheet(
            &mut entries,
            n,
            "<s:sheetData><s:row r='1'><s:c r='A1'><s:v>1</s:v></s:c></s:row></s:sheetData>",
        );
    }
    let cancel = Cancellation::default();
    let c = cancel.clone();
    let count = std::rc::Rc::new(std::cell::Cell::new(0));
    let steps = count.clone();
    CELL_STEP.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move || {
            steps.set(steps.get() + 1);
            if steps.get() == 2 {
                c.cancel();
            }
        }))
    });
    let result = extract(
        &fixtures::stored(&entries),
        &ResourceBudget::default(),
        &cancel,
    );
    CELL_STEP.with(|hook| *hook.borrow_mut() = None);
    assert_eq!(count.get(), 2);
    assert_eq!(result, Err(OfficeError::Cancelled));
}

#[test]
fn entry_row_and_reference_metadata_limits_apply_without_output() {
    let mut entries = fixture(1);
    sst(&mut entries, "<s:si/><s:si/>");
    let mut budget = ResourceBudget::default();
    budget.limits.max_segments = 1;
    assert_eq!(
        extract(
            &fixtures::stored(&entries),
            &budget,
            &Cancellation::default()
        ),
        Err(OfficeError::Limit)
    );
    let mut entries = fixture(1);
    sheet(
        &mut entries,
        1,
        "<s:sheetData><s:row r='1'/><s:row r='2'/></s:sheetData>",
    );
    assert_eq!(
        extract(
            &fixtures::stored(&entries),
            &budget,
            &Cancellation::default()
        ),
        Err(OfficeError::Limit)
    );
    let budget = ResourceBudget::default();
    let cancel = Cancellation::default();
    let mut work = Work::new(&budget, &cancel).unwrap();
    let mut totals = Totals {
        retained: budget.limits.max_decoded_text_bytes - 1,
        ..Totals::default()
    };
    let xml = format!(
        "<s:worksheet xmlns:s='{S}'><s:sheetData><s:row r='1'><s:c r='A1'/></s:row></s:sheetData></s:worksheet>"
    );
    assert_eq!(
        worksheet(xml.as_bytes(), &mut work, &[], &mut totals),
        Err(OfficeError::Limit)
    );
}

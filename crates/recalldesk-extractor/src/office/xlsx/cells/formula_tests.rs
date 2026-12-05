use super::super::super::tests::fixtures;
use super::super::tests::{fixture, replace};
use super::tests::{run, sheet};
use super::*;

fn row(cells: &str) -> String {
    format!("<s:sheetData><s:row r='1'>{cells}</s:row></s:sheetData>")
}
fn cell(kind: &str, body: &str) -> String {
    format!("<s:c r='A1' t='{kind}'>{body}</s:c>")
}

#[test]
fn boolean_values_are_validated_stored_text() {
    for value in ["0", "1"] {
        let mut entries = fixture(1);
        sheet(
            &mut entries,
            1,
            &row(&cell("b", &format!("<s:v>{value}</s:v>"))),
        );
        let result = run(&entries).unwrap();
        let c = &result.worksheets[0].cells[0];
        assert_eq!(c.kind, ValueKind::Boolean);
        assert_eq!(c.text.as_deref(), Some(value));
        assert!(c.formula.is_none());
        assert!(c.cached.is_none());
    }
    for value in ["2", "-1", "true", "FALSE", "", " 1"] {
        let mut entries = fixture(1);
        sheet(
            &mut entries,
            1,
            &row(&cell("b", &format!("<s:v>{value}</s:v>"))),
        );
        assert_eq!(run(&entries), Err(OfficeError::Xml));
    }
}

#[test]
fn stored_errors_are_never_coerced_or_calculated() {
    for value in [
        "#NULL!",
        "#DIV/0!",
        "#VALUE!",
        "#REF!",
        "#NAME?",
        "#NUM!",
        "#N/A",
        "#GETTING_DATA",
    ] {
        let mut entries = fixture(1);
        sheet(
            &mut entries,
            1,
            &row(&cell("e", &format!("<s:v>{value}</s:v>"))),
        );
        let result = run(&entries).unwrap();
        assert_eq!(result.worksheets[0].cells[0].kind, ValueKind::Error);
        assert_eq!(result.worksheets[0].cells[0].text.as_deref(), Some(value));
    }
    let mut entries = fixture(1);
    sheet(&mut entries, 1, &row(&cell("e", "<s:v>not an error</s:v>")));
    assert_eq!(run(&entries), Err(OfficeError::Xml));
}

#[test]
fn explicit_iso_dates_are_validated_without_conversion() {
    for value in [
        "2024-02-29",
        "2000-02-29T12:34:56Z",
        "2026-12-05T23:59:59.123+05:30",
        "2026-01-01T00:00:00-14:00",
        "2026-01-01T00:00:00",
    ] {
        let mut entries = fixture(1);
        sheet(
            &mut entries,
            1,
            &row(&cell("d", &format!("<s:v>{value}</s:v>"))),
        );
        let result = run(&entries).unwrap();
        assert_eq!(result.worksheets[0].cells[0].kind, ValueKind::Date);
        assert_eq!(result.worksheets[0].cells[0].text.as_deref(), Some(value));
    }
    for value in [
        "1900-02-29",
        "2023-02-29",
        "2026-04-31",
        "0000-01-01",
        "2026-13-01",
        "2026-01-00",
        "2026-1-01",
        "12/05/2026",
        "2026-01-01T24:00:00",
        "2026-01-01T12:00:60Z",
        "2026-01-01T12:00:00+14:01",
        "2026-01-01T12:00:00.Z",
        "2026-01-01T12:00:00+15:00",
        "2026-01-01T12:00:00+01:60",
    ] {
        assert!(!iso_date(value), "{value}");
    }
    let mut entries = fixture(1);
    sheet(
        &mut entries,
        1,
        &row("<s:c r='A1' s='42'><s:v>45000</s:v></s:c>"),
    );
    assert_eq!(
        run(&entries).unwrap().worksheets[0].cells[0].kind,
        ValueKind::Number
    );
}

#[test]
fn formulas_keep_typed_unverified_caches_separate() {
    for (kind, value, expected) in [
        ("n", "2", ValueKind::Number),
        ("str", "  cached text  ", ValueKind::StoredString),
        ("b", "1", ValueKind::Boolean),
        ("e", "#DIV/0!", ValueKind::Error),
        ("d", "2024-02-29", ValueKind::Date),
    ] {
        let mut entries = fixture(1);
        sheet(
            &mut entries,
            1,
            &row(&cell(
                kind,
                &format!("<s:f t='normal'>SUM(A2:A3)</s:f><s:v>{value}</s:v>"),
            )),
        );
        let result = run(&entries).unwrap();
        let c = &result.worksheets[0].cells[0];
        assert_eq!(c.formula.as_deref(), Some("SUM(A2:A3)"));
        assert!(c.text.is_none());
        let cached = c.cached.as_ref().unwrap();
        assert_eq!(cached.kind, expected);
        assert_eq!(cached.text, value);
        assert_eq!(
            result.output_bytes,
            ("SUM(A2:A3)".len() + value.len()) as u64
        );
        assert_eq!(result.cell_count, 1);
    }
}

#[test]
fn absent_and_empty_cached_values_are_distinct() {
    for kind in ["n", "b", "e", "d", "str"] {
        let mut entries = fixture(1);
        sheet(&mut entries, 1, &row(&cell(kind, "<s:f>1+1</s:f>")));
        let result = run(&entries).unwrap();
        let c = &result.worksheets[0].cells[0];
        assert_eq!(c.formula.as_deref(), Some("1+1"));
        assert!(c.cached.is_none());
        assert!(c.text.is_none());
        assert_eq!(result.output_bytes, 3);
    }
    let mut entries = fixture(1);
    sheet(
        &mut entries,
        1,
        &row(&cell("str", "<s:f>IF(A2,A3,A4)</s:f><s:v/>")),
    );
    assert_eq!(
        run(&entries).unwrap().worksheets[0].cells[0]
            .cached
            .as_ref()
            .unwrap()
            .text,
        ""
    );
    sheet(
        &mut entries,
        1,
        &row(&cell("str", "<s:v>orphan cache</s:v>")),
    );
    assert_eq!(run(&entries), Err(OfficeError::Xml));
}

#[test]
fn unsupported_formula_attributes_and_placement_fail() {
    for formula in [
        "<s:f t='shared' si='0'>A2</s:f>",
        "<s:f t='array' ref='A1:A4'>A2</s:f>",
        "<s:f t='dataTable'>A2</s:f>",
        "<s:f ref='A1:A2'>A2</s:f>",
        "<s:f t='normal' ca='1'>A2</s:f>",
    ] {
        let mut entries = fixture(1);
        sheet(&mut entries, 1, &row(&cell("n", formula)));
        assert_eq!(run(&entries), Err(OfficeError::Unsupported), "{formula}");
    }
    for body in [
        "<s:f/>",
        "<s:f> </s:f>",
        "<s:f>1</s:f><s:f>2</s:f>",
        "<s:v>2</s:v><s:f>1+1</s:f>",
        "<s:f>1</s:f><s:v>2</s:v><s:v>3</s:v>",
    ] {
        let mut entries = fixture(1);
        sheet(&mut entries, 1, &row(&cell("n", body)));
        assert!(run(&entries).is_err(), "{body}");
    }
    for kind in ["s", "inlineStr"] {
        let mut entries = fixture(1);
        sheet(&mut entries, 1, &row(&cell(kind, "<s:f>1</s:f>")));
        assert_eq!(run(&entries), Err(OfficeError::Xml));
    }
}

#[test]
fn external_formula_text_is_inert_and_visibility_still_filters() {
    let formula = "'[external.xlsx]Hidden'!A1";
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
    sheet(
        &mut entries,
        1,
        &format!(
            "<s:cols><s:col min='2' max='2' hidden='1'/></s:cols><s:sheetData><s:row r='1' hidden='1'>{}</s:row><s:row r='2'><s:c r='A2'><s:f>{formula}</s:f></s:c><s:c r='B2'><s:f>SECRET</s:f><s:v>99</s:v></s:c></s:row></s:sheetData>",
            cell("n", "<s:f>SECRET</s:f><s:v>99</s:v>")
        ),
    );
    for n in [2, 3] {
        sheet(
            &mut entries,
            n,
            &row(&cell("n", "<s:f>SECRET</s:f><s:v>99</s:v>")),
        );
    }
    let result = run(&entries).unwrap();
    assert_eq!(result.worksheets.len(), 1);
    assert_eq!(result.worksheets[0].cells.len(), 1);
    assert_eq!(
        result.worksheets[0].cells[0].formula.as_deref(),
        Some(formula)
    );
    assert_eq!(result.output_bytes, formula.len() as u64);
}

#[test]
fn formula_and_cache_limits_are_aggregate_across_sheets() {
    let mut entries = fixture(2);
    let formula = "X".repeat(300);
    let cache = "Y".repeat(300);
    for n in [1, 2] {
        sheet(
            &mut entries,
            n,
            &row(&cell(
                "str",
                &format!("<s:f>{formula}</s:f><s:v>{cache}</s:v>"),
            )),
        );
    }
    let data = fixtures::stored(&entries);
    let mut budget = ResourceBudget::default();
    budget.limits.max_output_text_bytes = 1200;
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
    let budget = ResourceBudget::default();
    let cancel = Cancellation::default();
    let mut work = Work::new(&budget, &cancel).unwrap();
    let mut totals = Totals {
        retained: budget.limits.max_decoded_text_bytes - 200,
        ..Totals::default()
    };
    let xml = format!(
        "<s:worksheet xmlns:s='{S}'>{}</s:worksheet>",
        row(&cell("n", &format!("<s:f>{formula}</s:f>")))
    );
    assert_eq!(
        worksheet(xml.as_bytes(), &mut work, &[], &mut totals),
        Err(OfficeError::Limit)
    );
}

#[test]
fn formula_cancellation_and_late_failure_discard_staged_output() {
    let mut entries = fixture(2);
    for n in [1, 2] {
        sheet(
            &mut entries,
            n,
            &row(&cell("n", "<s:f>1+1</s:f><s:v>2</s:v>")),
        );
    }
    let cancel = Cancellation::default();
    let c = cancel.clone();
    let steps = std::rc::Rc::new(std::cell::Cell::new(0));
    let count = steps.clone();
    CELL_STEP.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move || {
            count.set(count.get() + 1);
            if count.get() == 2 {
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
    assert_eq!(steps.get(), 2);
    assert_eq!(result, Err(OfficeError::Cancelled));
    sheet(
        &mut entries,
        2,
        &row(&cell("n", "<s:f t='array'>bad</s:f>")),
    );
    assert_eq!(run(&entries), Err(OfficeError::Unsupported));
}

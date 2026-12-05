//! Checks the XLSX worker's public structure independently; never opens the source package.
use crate::*;
use std::collections::{BTreeMap, BTreeSet};

type Result<T> = std::result::Result<T, ExtractionFailure>;
const MAX_ROW: u32 = 1_048_576;
const MAX_COLUMN: u32 = 16_384;

fn invalid<T>() -> Result<T> {
    Err(ExtractionFailure::IpcProtocol)
}

fn charge(total: &mut u64, amount: u64, cap: u64) -> Result<()> {
    *total = total
        .checked_add(amount)
        .filter(|value| *value <= cap)
        .ok_or(ExtractionFailure::ResourceLimitExceeded)?;
    Ok(())
}

fn operational_failure(failure: &ExtractionFailure) -> bool {
    matches!(
        failure,
        ExtractionFailure::Cancelled
            | ExtractionFailure::TimedOut
            | ExtractionFailure::ResourceLimitExceeded
            | ExtractionFailure::SourceChanged
            | ExtractionFailure::WorkerCrashed
            | ExtractionFailure::WorkerExited
            | ExtractionFailure::WorkerCleanupFailed
            | ExtractionFailure::IpcProtocol
            | ExtractionFailure::IpcMalformed
    )
}

fn empty_supervisor_failure(result: &ExtractionResult) -> bool {
    result.parser_identity.is_none()
        && result.failure.is_some()
        && result.segments.is_empty()
        && result.warnings.is_empty()
        && result.text_metadata.is_none()
        && result.pdf_metadata.is_none()
        && result.document_parts.is_empty()
        && result.worksheets.is_empty()
        && result.statistics.input_bytes == 0
        && result.statistics.output_text_bytes == 0
        && result.statistics.segment_count == 0
        && result.statistics.elapsed_ms == 0
}

fn valid_package_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 1024
        && path.is_ascii()
        && !path
            .bytes()
            .any(|byte| byte <= 32 || byte >= 127 || b"\\:%?#<>|\"*".contains(&byte))
        && !path.split('/').any(|part| {
            part.is_empty()
                || part == "."
                || part == ".."
                || part.ends_with('.')
                || part.eq_ignore_ascii_case("_rels")
        })
        && !path.to_ascii_lowercase().ends_with(".rels")
        && !path.eq_ignore_ascii_case("[Content_Types].xml")
}

fn sheet_name_key(name: &str) -> Option<String> {
    if name.is_empty()
        || name.encode_utf16().count() > 31
        || name.starts_with('\'')
        || name.ends_with('\'')
        || name
            .chars()
            .any(|character| character.is_control() || ":\\/?*[]".contains(character))
    {
        return None;
    }
    Some(
        name.chars()
            .flat_map(char::to_uppercase)
            .flat_map(char::to_lowercase)
            .collect(),
    )
}

#[derive(Default)]
struct CellRoles {
    value: bool,
    formula: bool,
    cached: bool,
}

pub(super) fn validate(
    request: &ExtractionRequest,
    result: &ExtractionResult,
    budget: &ResourceBudget,
) -> Result<()> {
    let limits = &budget.limits;
    if !result.document_parts.is_empty()
        || result.text_metadata.is_some()
        || result.pdf_metadata.is_some()
    {
        return invalid();
    }

    match result.parser_identity.as_deref() {
        None if empty_supervisor_failure(result) => return Ok(()),
        Some("xlsx-core/1") => {}
        _ => return invalid(),
    }
    if result.parser_identity.is_some()
        && result.statistics.input_bytes == 0
        && result.failure.as_ref().is_some_and(operational_failure)
    {
        return invalid();
    }
    if result.job_id != request.job_id
        || result.statistics.input_bytes != request.bytes.len() as u64
        || result.state == ExtractionState::Partial
        || !result.warnings.is_empty()
    {
        return invalid();
    }
    if result.state != ExtractionState::Completed {
        if !result.segments.is_empty()
            || !result.worksheets.is_empty()
            || result.statistics.output_text_bytes != 0
            || result.statistics.segment_count != 0
        {
            return invalid();
        }
        return Ok(());
    }
    if result.failure.is_some() {
        return invalid();
    }

    let worksheet_cap = limits
        .max_document_pages
        .min(limits.max_archive_entries)
        .min(limits.max_relationships);
    if result.worksheets.len() > worksheet_cap as usize
        || result.segments.len() > limits.max_segments as usize
    {
        return Err(ExtractionFailure::ResourceLimitExceeded);
    }

    let mut metadata_bytes = 0;
    let metadata_cap = limits.max_decoded_text_bytes;
    let mut worksheet_ids = BTreeSet::new();
    let mut worksheet_names = BTreeSet::new();
    let mut worksheet_parts = BTreeSet::new();
    let mut worksheet_ordinals = BTreeSet::new();
    let mut previous_ordinal = 0;
    for (index, worksheet) in result.worksheets.iter().enumerate() {
        let expected_id = u32::try_from(index)
            .ok()
            .and_then(|value| value.checked_add(1))
            .ok_or(ExtractionFailure::ResourceLimitExceeded)?;
        let Some(name_key) = sheet_name_key(&worksheet.name) else {
            return invalid();
        };
        if worksheet.id.0 != expected_id
            || worksheet.workbook_ordinal == 0
            || worksheet.workbook_ordinal <= previous_ordinal
            || worksheet.workbook_ordinal > worksheet_cap
            || !valid_package_path(&worksheet.package_part)
            || !worksheet_ids.insert(worksheet.id.0)
            || !worksheet_names.insert(name_key)
            || !worksheet_parts.insert(worksheet.package_part.to_ascii_lowercase())
            || !worksheet_ordinals.insert(worksheet.workbook_ordinal)
        {
            return invalid();
        }
        previous_ordinal = worksheet.workbook_ordinal;
        charge(
            &mut metadata_bytes,
            std::mem::size_of::<WorksheetMetadata>() as u64,
            metadata_cap,
        )?;
        charge(
            &mut metadata_bytes,
            worksheet.name.len() as u64,
            metadata_cap,
        )?;
        charge(
            &mut metadata_bytes,
            worksheet.package_part.len() as u64,
            metadata_cap,
        )?;
    }

    let mut output_bytes = 0;
    let mut observed_cells = BTreeSet::new();
    let mut roles: BTreeMap<(u32, u32, u32), CellRoles> = BTreeMap::new();
    let mut previous_location: Option<(u32, u32, u32, u8)> = None;
    for segment in &result.segments {
        if segment.kind != SegmentKind::Cell {
            return invalid();
        }
        let SourceLocation::SpreadsheetCell {
            worksheet_id,
            row,
            column,
            value_kind,
            role,
        } = &segment.location
        else {
            return invalid();
        };
        if !worksheet_ids.contains(&worksheet_id.0)
            || *row == 0
            || *row > MAX_ROW
            || *column == 0
            || *column > MAX_COLUMN
        {
            return invalid();
        }
        let key = (worksheet_id.0, *row, *column);
        let rank = match role {
            SpreadsheetContentRole::Value | SpreadsheetContentRole::FormulaText => 0u8,
            SpreadsheetContentRole::CachedResult => 1u8,
        };
        let ordered = (worksheet_id.0, *row, *column, rank);
        if previous_location.is_some_and(|previous| previous >= ordered) {
            return invalid();
        }
        previous_location = Some(ordered);
        observed_cells.insert(key);
        let entry = roles.entry(key).or_default();
        match role {
            SpreadsheetContentRole::Value => {
                if entry.value
                    || entry.formula
                    || entry.cached
                    || matches!(
                        value_kind,
                        SpreadsheetValueKind::Formula | SpreadsheetValueKind::StoredString
                    )
                {
                    return invalid();
                }
                if !valid_stored_value(*value_kind, &segment.text) {
                    return invalid();
                }
                entry.value = true;
            }
            SpreadsheetContentRole::FormulaText => {
                if entry.value
                    || entry.formula
                    || entry.cached
                    || *value_kind != SpreadsheetValueKind::Formula
                    || segment.text.trim().is_empty()
                {
                    return invalid();
                }
                entry.formula = true;
            }
            SpreadsheetContentRole::CachedResult => {
                if entry.value
                    || !entry.formula
                    || entry.cached
                    || !valid_cached_value(*value_kind, &segment.text)
                {
                    return invalid();
                }
                entry.cached = true;
            }
        }
        charge(
            &mut output_bytes,
            segment.text.len() as u64,
            limits.max_output_text_bytes,
        )?;
        charge(
            &mut metadata_bytes,
            std::mem::size_of::<SourceLocation>() as u64,
            metadata_cap,
        )?;
    }
    if observed_cells.len() > limits.max_segments as usize
        || output_bytes > limits.max_decoded_text_bytes
    {
        return Err(ExtractionFailure::ResourceLimitExceeded);
    }
    if result.statistics.output_text_bytes != output_bytes
        || result.statistics.segment_count as usize != result.segments.len()
    {
        return invalid();
    }
    Ok(())
}

fn valid_stored_value(kind: SpreadsheetValueKind, text: &str) -> bool {
    match kind {
        SpreadsheetValueKind::Empty => text.is_empty(),
        SpreadsheetValueKind::Number => numeric(text),
        SpreadsheetValueKind::Boolean => matches!(text, "0" | "1"),
        SpreadsheetValueKind::Error => valid_error(text),
        SpreadsheetValueKind::Date => iso_date(text),
        SpreadsheetValueKind::SharedString
        | SpreadsheetValueKind::InlineString
        | SpreadsheetValueKind::StoredString => true,
        SpreadsheetValueKind::Formula => false,
    }
}

fn valid_cached_value(kind: SpreadsheetValueKind, text: &str) -> bool {
    matches!(
        kind,
        SpreadsheetValueKind::Number
            | SpreadsheetValueKind::Boolean
            | SpreadsheetValueKind::Error
            | SpreadsheetValueKind::Date
            | SpreadsheetValueKind::StoredString
    ) && valid_stored_value(kind, text)
}

fn valid_error(text: &str) -> bool {
    [
        "#NULL!",
        "#DIV/0!",
        "#VALUE!",
        "#REF!",
        "#NAME?",
        "#NUM!",
        "#N/A",
        "#GETTING_DATA",
    ]
    .contains(&text)
}

fn numeric(value: &str) -> bool {
    let mut value = value.strip_prefix(['+', '-']).unwrap_or(value);
    let mut digits = 0;
    while value.as_bytes().first().is_some_and(u8::is_ascii_digit) {
        value = &value[1..];
        digits += 1;
    }
    if let Some(rest) = value.strip_prefix('.') {
        value = rest;
        while value.as_bytes().first().is_some_and(u8::is_ascii_digit) {
            value = &value[1..];
            digits += 1;
        }
    }
    if digits == 0 {
        return false;
    }
    if let Some(rest) = value.strip_prefix(['e', 'E']) {
        value = rest.strip_prefix(['+', '-']).unwrap_or(rest);
        return !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit());
    }
    value.is_empty()
}

fn iso_date(value: &str) -> bool {
    if !value.is_ascii() {
        return false;
    }
    let bytes = value.as_bytes();
    let number = |start: usize, end: usize| -> Option<u32> {
        let digits = value.get(start..end)?;
        if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        digits.parse().ok()
    };
    if bytes.len() < 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    let (Some(year), Some(month), Some(day)) = (number(0, 4), number(5, 7), number(8, 10)) else {
        return false;
    };
    if year == 0 {
        return false;
    }
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    if day == 0 || day > days {
        return false;
    }
    if bytes.len() == 10 {
        return true;
    }
    if bytes.len() < 19 || bytes[10] != b'T' || bytes[13] != b':' || bytes[16] != b':' {
        return false;
    }
    let (Some(hour), Some(minute), Some(second)) = (number(11, 13), number(14, 16), number(17, 19))
    else {
        return false;
    };
    if hour > 23 || minute > 59 || second > 59 {
        return false;
    }
    let mut end = 19;
    if bytes.get(end) == Some(&b'.') {
        end += 1;
        let start = end;
        while bytes.get(end).is_some_and(u8::is_ascii_digit) {
            end += 1;
        }
        if end == start {
            return false;
        }
    }
    let tail = &value[end..];
    if tail.is_empty() || tail == "Z" {
        return true;
    }
    if tail.len() != 6 || !tail.starts_with(['+', '-']) || tail.as_bytes()[3] != b':' {
        return false;
    }
    let (Some(offset_hour), Some(offset_minute)) =
        (number(end + 1, end + 3), number(end + 4, end + 6))
    else {
        return false;
    };
    offset_hour <= 14 && offset_minute <= 59 && (offset_hour != 14 || offset_minute == 0)
}

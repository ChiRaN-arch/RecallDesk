//! Prepared public results, callable only from the private XLSX foundation.
use super::*;
use crate::{
    ExtractionFailure, ExtractionRequest, ExtractionResult, ExtractionState, ExtractionStatistics,
    SegmentKind, SourceLocation, SpreadsheetContentRole, SpreadsheetValueKind, TextSegment,
    WorksheetId, WorksheetMetadata,
};
use std::time::Instant;

fn check(cancel: &Cancellation, budget: &ResourceBudget, started: Instant) -> Result<()> {
    if cancel.is_cancelled() {
        return Err(OfficeError::Cancelled);
    }
    if started.elapsed() >= budget.limits.parsing_duration {
        return Err(OfficeError::TimedOut);
    }
    Ok(())
}
fn value_kind(kind: ValueKind) -> SpreadsheetValueKind {
    match kind {
        ValueKind::Empty => SpreadsheetValueKind::Empty,
        ValueKind::Number => SpreadsheetValueKind::Number,
        ValueKind::SharedString => SpreadsheetValueKind::SharedString,
        ValueKind::InlineString => SpreadsheetValueKind::InlineString,
        ValueKind::Boolean => SpreadsheetValueKind::Boolean,
        ValueKind::Error => SpreadsheetValueKind::Error,
        ValueKind::Date => SpreadsheetValueKind::Date,
        ValueKind::StoredString => SpreadsheetValueKind::StoredString,
    }
}

struct Publication {
    worksheets: Vec<WorksheetMetadata>,
    segments: Vec<TextSegment>,
    metadata_bytes: u64,
    output_bytes: u64,
    segment_count: u32,
}
impl Publication {
    fn push(
        &mut self,
        location: SourceLocation,
        text: String,
        budget: &ResourceBudget,
    ) -> Result<()> {
        self.segment_count = self
            .segment_count
            .checked_add(1)
            .filter(|n| *n <= budget.limits.max_segments)
            .ok_or(OfficeError::Limit)?;
        add(
            &mut self.metadata_bytes,
            std::mem::size_of::<SourceLocation>() as u64,
            budget.limits.max_decoded_text_bytes,
        )?;
        add(
            &mut self.output_bytes,
            text.len() as u64,
            budget.limits.max_output_text_bytes,
        )?;
        self.segments.push(TextSegment {
            kind: SegmentKind::Cell,
            location,
            text,
        });
        Ok(())
    }
}

fn publish(
    staged: ExtractedWorkbook,
    budget: &ResourceBudget,
    cancel: &Cancellation,
    started: Instant,
) -> Result<Publication> {
    budget.validate().map_err(|_| OfficeError::Limit)?;
    let mut out = Publication {
        worksheets: Vec::new(),
        segments: Vec::new(),
        metadata_bytes: 0,
        output_bytes: 0,
        segment_count: 0,
    };
    let mut cell_count = 0;
    let mut previous_ordinal = 0;
    for worksheet in staged.worksheets {
        check(cancel, budget, started)?;
        let identity = worksheet.identity;
        if identity.visibility != Visibility::Visible {
            continue;
        }
        if identity.ordinal <= previous_ordinal {
            return Err(OfficeError::Xml);
        }
        previous_ordinal = identity.ordinal;
        let id = WorksheetId(
            u32::try_from(out.worksheets.len())
                .ok()
                .and_then(|n| n.checked_add(1))
                .ok_or(OfficeError::Limit)?,
        );
        if id.0
            > budget
                .limits
                .max_document_pages
                .min(budget.limits.max_archive_entries)
                .min(budget.limits.max_relationships)
        {
            return Err(OfficeError::Limit);
        }
        add(
            &mut out.metadata_bytes,
            std::mem::size_of::<WorksheetMetadata>() as u64,
            budget.limits.max_decoded_text_bytes,
        )?;
        add(
            &mut out.metadata_bytes,
            identity.name.len() as u64,
            budget.limits.max_decoded_text_bytes,
        )?;
        add(
            &mut out.metadata_bytes,
            identity.part.len() as u64,
            budget.limits.max_decoded_text_bytes,
        )?;
        out.worksheets.push(WorksheetMetadata {
            id,
            name: identity.name,
            workbook_ordinal: identity.ordinal,
            package_part: identity.part,
        });
        for cell in worksheet.cells {
            #[cfg(test)]
            PUBLIC_STEP.with(|hook| {
                if let Some(hook) = hook.borrow().as_ref() {
                    hook();
                }
            });
            check(cancel, budget, started)?;
            add(&mut cell_count, 1, u64::from(budget.limits.max_segments))?;
            let location = |kind, role| SourceLocation::SpreadsheetCell {
                worksheet_id: id,
                row: cell.row,
                column: cell.column,
                value_kind: kind,
                role,
            };
            if let Some(formula) = cell.formula {
                out.push(
                    location(
                        SpreadsheetValueKind::Formula,
                        SpreadsheetContentRole::FormulaText,
                    ),
                    formula,
                    budget,
                )?;
                check(cancel, budget, started)?;
                if let Some(cache) = cell.cached {
                    out.push(
                        location(value_kind(cache.kind), SpreadsheetContentRole::CachedResult),
                        cache.text,
                        budget,
                    )?;
                }
            } else {
                out.push(
                    location(value_kind(cell.kind), SpreadsheetContentRole::Value),
                    cell.text.unwrap_or_default(),
                    budget,
                )?;
            }
        }
    }
    if out.output_bytes != staged.output_bytes || cell_count != staged.cell_count {
        return Err(OfficeError::Xml);
    }
    check(cancel, budget, started)?;
    Ok(out)
}

pub(super) fn public_result(
    request: &ExtractionRequest,
    budget: &ResourceBudget,
    cancel: &Cancellation,
) -> ExtractionResult {
    let started = Instant::now();
    let outcome = extract(&request.bytes, budget, cancel)
        .and_then(|staged| publish(staged, budget, cancel, started));
    let (state, failure, out) = match outcome {
        Ok(out) => (ExtractionState::Completed, None, Some(out)),
        Err(e) => {
            let (state, failure) = match e {
                OfficeError::Cancelled => {
                    (ExtractionState::Cancelled, ExtractionFailure::Cancelled)
                }
                OfficeError::TimedOut => (ExtractionState::TimedOut, ExtractionFailure::TimedOut),
                OfficeError::Limit => (
                    ExtractionState::ResourceLimitExceeded,
                    ExtractionFailure::ResourceLimitExceeded,
                ),
                OfficeError::Encrypted => (
                    ExtractionState::Encrypted,
                    ExtractionFailure::EncryptedDocument,
                ),
                OfficeError::Unsupported
                | OfficeError::Encoding
                | OfficeError::LegacyOrEncrypted => (
                    ExtractionState::Unsupported,
                    ExtractionFailure::UnsupportedFormat,
                ),
                _ => (
                    ExtractionState::ParserFailed,
                    ExtractionFailure::ParserFailed("invalid XLSX package".into()),
                ),
            };
            (state, Some(failure), None)
        }
    };
    let out = out.unwrap_or(Publication {
        worksheets: vec![],
        segments: vec![],
        metadata_bytes: 0,
        output_bytes: 0,
        segment_count: 0,
    });
    ExtractionResult {
        job_id: request.job_id,
        state,
        segments: out.segments,
        warnings: vec![],
        failure,
        statistics: ExtractionStatistics {
            input_bytes: request.bytes.len() as u64,
            output_text_bytes: out.output_bytes,
            segment_count: out.segment_count,
            elapsed_ms: started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64,
        },
        text_metadata: None,
        pdf_metadata: None,
        document_parts: vec![],
        parser_identity: None,
        worksheets: out.worksheets,
        presentation_slides: vec![],
    }
}

#[cfg(test)]
thread_local! { static PUBLIC_STEP: std::cell::RefCell<Option<Box<dyn Fn()>>> = std::cell::RefCell::new(None); }
#[cfg(test)]
mod tests;

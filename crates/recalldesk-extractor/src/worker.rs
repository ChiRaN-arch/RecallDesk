use crate::registry::Parser;
use crate::{
    ExtractionFailure, ExtractionRequest, ExtractionResult, ExtractionState, ExtractionStatistics,
    ExtractionWarning, ExtractionWarningKind, IpcError, IpcMessage, SyntheticEchoParser,
};
use recalldesk_database::ResourceBudget;
use std::io::{Read, Write};
use std::time::Duration;

#[derive(Debug, Clone, Copy)]
pub enum SyntheticWorkerMode {
    Normal,
    Crash,
    Timeout,
    Partial,
}

mod supervisor_adapter;
pub use supervisor_adapter::SpawnedWorker;

mod docx_validation;
mod pptx_validation;
mod xlsx_validation;
fn is_docx_request(request: &ExtractionRequest) -> bool {
    request.format_hint == crate::DocumentFormat::Office
        || (request.format_hint == crate::DocumentFormat::Unknown
            && request.bytes.starts_with(b"PK\x03\x04"))
}

fn is_xlsx_request(request: &ExtractionRequest) -> bool {
    request.format_hint == crate::DocumentFormat::Spreadsheet
}

pub fn validate_result(
    request: &ExtractionRequest,
    result: &ExtractionResult,
    budget: &ResourceBudget,
) -> Result<(), ExtractionFailure> {
    validate_result_inner(request, result, budget, false)
}

fn validate_result_inner(
    request: &ExtractionRequest,
    result: &ExtractionResult,
    budget: &ResourceBudget,
    office_probe: bool,
) -> Result<(), ExtractionFailure> {
    budget
        .reject_input_size(request.bytes.len() as u64)
        .map_err(|_| ExtractionFailure::ResourceLimitExceeded)?;
    let has_presentation_semantics = !result.presentation_slides.is_empty()
        || result.segments.iter().any(|s| {
            matches!(
                s.location,
                crate::SourceLocation::PresentationText { .. }
                    | crate::SourceLocation::PresentationTableCell { .. }
            )
        });
    if request.format_hint != crate::DocumentFormat::Presentation && has_presentation_semantics {
        return Err(ExtractionFailure::IpcProtocol);
    }
    if request.format_hint == crate::DocumentFormat::Presentation {
        pptx_validation::validate(request, result, budget)?;
    }
    if is_xlsx_request(request) {
        xlsx_validation::validate(request, result, budget)?;
    } else if !result.worksheets.is_empty()
        || result
            .segments
            .iter()
            .any(|s| matches!(s.location, crate::SourceLocation::SpreadsheetCell { .. }))
    {
        return Err(ExtractionFailure::IpcProtocol);
    }
    if is_docx_request(request) && !office_probe {
        docx_validation::validate(result, budget)?;
    } else if !is_xlsx_request(request)
        && request.format_hint != crate::DocumentFormat::Presentation
        && (result.parser_identity.is_some()
            || !result.document_parts.is_empty()
            || result
                .segments
                .iter()
                .any(|s| matches!(s.location, crate::SourceLocation::DocumentPart { .. })))
    {
        return Err(ExtractionFailure::IpcProtocol);
    }
    if result.job_id != request.job_id {
        return Err(ExtractionFailure::IpcProtocol);
    }
    let expected_failure = match result.state {
        ExtractionState::Queued | ExtractionState::Running => {
            return Err(ExtractionFailure::IpcProtocol);
        }
        ExtractionState::Completed | ExtractionState::Partial => None,
        ExtractionState::Unsupported => Some(ExtractionFailure::UnsupportedFormat),
        ExtractionState::Encrypted => Some(ExtractionFailure::EncryptedDocument),
        ExtractionState::Cancelled => Some(ExtractionFailure::Cancelled),
        ExtractionState::TimedOut => Some(ExtractionFailure::TimedOut),
        ExtractionState::ResourceLimitExceeded => Some(ExtractionFailure::ResourceLimitExceeded),
        ExtractionState::SourceChanged => Some(ExtractionFailure::SourceChanged),
        ExtractionState::ParserFailed => {
            if !matches!(
                result.failure,
                Some(
                    ExtractionFailure::ParserFailed(_)
                        | ExtractionFailure::IpcProtocol
                        | ExtractionFailure::IpcMalformed
                        | ExtractionFailure::WorkerCrashed
                        | ExtractionFailure::WorkerExited
                        | ExtractionFailure::WorkerCleanupFailed
                )
            ) {
                return Err(ExtractionFailure::IpcProtocol);
            }
            result.failure.clone()
        }
    };
    if result.failure != expected_failure {
        return Err(ExtractionFailure::IpcProtocol);
    }
    if result.segments.len() > budget.limits.max_segments as usize || result.warnings.len() > 64 {
        return Err(ExtractionFailure::ResourceLimitExceeded);
    }
    let output = result
        .segments
        .iter()
        .try_fold(0u64, |sum, segment| {
            sum.checked_add(segment.text.len() as u64)
        })
        .ok_or(ExtractionFailure::ResourceLimitExceeded)?;
    if output > budget.limits.max_output_text_bytes {
        return Err(ExtractionFailure::ResourceLimitExceeded);
    }
    if output > budget.limits.max_decoded_text_bytes {
        return Err(ExtractionFailure::ResourceLimitExceeded);
    }
    for segment in &result.segments {
        match &segment.location {
            crate::SourceLocation::Line {
                number,
                start_byte,
                end_byte,
            } => {
                if *number == 0 || *start_byte > *end_byte || *end_byte > request.bytes.len() as u64
                {
                    return Err(ExtractionFailure::IpcProtocol);
                }
            }
            crate::SourceLocation::LineRange { start, end } => {
                if *start == 0 || *start > *end {
                    return Err(ExtractionFailure::IpcProtocol);
                }
            }
            crate::SourceLocation::ByteRange { start, end }
                if *start > *end || *end > request.bytes.len() as u64 =>
            {
                return Err(ExtractionFailure::IpcProtocol);
            }
            crate::SourceLocation::ByteRange { .. } => {}
            _ => {}
        }
    }
    if let Some(metadata) = &result.text_metadata {
        if metadata.encoding == crate::DetectedEncoding::Unsupported {
            return Err(ExtractionFailure::IpcProtocol);
        }
        if result.state == ExtractionState::Completed
            && metadata.encoding == crate::DetectedEncoding::Ascii
            && result
                .segments
                .iter()
                .any(|segment| segment.text.as_bytes().iter().any(|b| !b.is_ascii()))
        {
            return Err(ExtractionFailure::IpcProtocol);
        }
    } else if matches!(
        request.format_hint,
        crate::DocumentFormat::PlainText | crate::DocumentFormat::SourceCode
    ) {
        return Err(ExtractionFailure::IpcProtocol);
    }
    if matches!(request.format_hint, crate::DocumentFormat::Pdf) {
        if matches!(
            result.state,
            ExtractionState::Completed
                | ExtractionState::Partial
                | ExtractionState::ResourceLimitExceeded
        ) {
            let Some(pdf) = &result.pdf_metadata else {
                return Err(ExtractionFailure::IpcProtocol);
            };
            if matches!(
                result.state,
                ExtractionState::Completed | ExtractionState::Partial
            ) && result.text_metadata.as_ref().is_none_or(|metadata| {
                matches!(metadata.encoding, crate::DetectedEncoding::Unsupported)
            }) {
                return Err(ExtractionFailure::IpcProtocol);
            }
            if pdf.processed_pages > pdf.total_pages
                || pdf
                    .pages_with_text
                    .checked_add(pdf.pages_without_text)
                    .is_none_or(|sum| sum > pdf.processed_pages)
            {
                return Err(ExtractionFailure::IpcProtocol);
            }
            if matches!(
                result.state,
                ExtractionState::Completed | ExtractionState::Partial
            ) {
                if pdf.total_pages > budget.limits.max_document_pages {
                    return Err(ExtractionFailure::ResourceLimitExceeded);
                }
                if pdf.pages_with_text as usize != result.segments.len()
                    || (result.state == ExtractionState::Completed
                        && (pdf.processed_pages != pdf.total_pages
                            || pdf.pages_with_text.checked_add(pdf.pages_without_text)
                                != Some(pdf.processed_pages)))
                {
                    return Err(ExtractionFailure::IpcProtocol);
                }
            }
            let mut previous_page = 0u32;
            for segment in &result.segments {
                if segment.kind != crate::SegmentKind::Page {
                    return Err(ExtractionFailure::IpcProtocol);
                }
                match segment.location {
                    crate::SourceLocation::Page { number }
                        if number == 0 || number > pdf.processed_pages =>
                    {
                        return Err(ExtractionFailure::IpcProtocol);
                    }
                    crate::SourceLocation::Page { number } => {
                        if number <= previous_page {
                            return Err(ExtractionFailure::IpcProtocol);
                        }
                        previous_page = number;
                    }
                    _ => return Err(ExtractionFailure::IpcProtocol),
                }
            }
        }
        if result.state == ExtractionState::Encrypted {
            match &result.pdf_metadata {
                Some(pdf) if pdf.encrypted => {}
                _ => return Err(ExtractionFailure::IpcProtocol),
            }
        }
    } else if result.pdf_metadata.is_some() {
        return Err(ExtractionFailure::IpcProtocol);
    }
    if result.statistics.output_text_bytes != output
        || result.statistics.segment_count as usize != result.segments.len()
        || (result.statistics.input_bytes != request.bytes.len() as u64
            && !(result.failure.is_some() && result.statistics.input_bytes == 0))
    {
        return Err(ExtractionFailure::IpcProtocol);
    }
    if result.failure.is_some() && !result.segments.is_empty() {
        return Err(ExtractionFailure::IpcProtocol);
    }
    crate::ipc::encode_result(result, budget.limits.max_ipc_response_bytes)
        .map_err(|_| ExtractionFailure::ResourceLimitExceeded)?;
    Ok(())
}

pub fn run_synthetic_worker<R: Read, W: Write>(
    mut input: R,
    mut output: W,
    budget: &ResourceBudget,
) -> Result<(), IpcError> {
    loop {
        let mut first = [0u8; 1];
        match input.read(&mut first) {
            Ok(0) => return Ok(()),
            Ok(_) => {}
            Err(_) => return Err(IpcError::Io),
        }
        let mut framed_input = std::io::Cursor::new(first).chain(&mut input);
        let frame =
            match crate::ipc::read_frame(&mut framed_input, budget.limits.max_ipc_request_bytes) {
                Ok(frame) => frame,
                Err(IpcError::Io) => return Err(IpcError::MalformedMessage),
                Err(error) => return Err(error),
            };
        let message = crate::ipc::decode_message(&frame, budget.limits.max_ipc_request_bytes)?;
        let request = match message {
            IpcMessage::Request(request) => request,
            IpcMessage::Result(_) => return Err(IpcError::UnexpectedMessage),
        };
        let data = String::from_utf8_lossy(&request.bytes).into_owned();
        let result = if is_docx_request(&request) {
            crate::office::docx::extract(&request, budget, &crate::Cancellation::default())
        } else if is_xlsx_request(&request) {
            crate::office::xlsx::extract(&request, budget, &crate::Cancellation::default())
        } else if request.format_hint == crate::DocumentFormat::Presentation {
            crate::office::pptx::content::extract_public(
                &request,
                budget,
                &crate::Cancellation::default(),
            )
        } else if data.contains("crash") {
            std::process::exit(9);
        } else if data.contains("timeout") {
            std::thread::sleep(Duration::from_secs(5));
            synthetic_result(request, budget)
        } else if data.contains("encrypted") {
            ExtractionResult {
                job_id: request.job_id,
                state: ExtractionState::Encrypted,
                segments: Vec::new(),
                warnings: Vec::new(),
                statistics: ExtractionStatistics {
                    input_bytes: request.bytes.len() as u64,
                    output_text_bytes: 0,
                    segment_count: 0,
                    elapsed_ms: 0,
                },
                failure: Some(ExtractionFailure::EncryptedDocument),
                text_metadata: None,
                pdf_metadata: None,
                document_parts: vec![],
                parser_identity: None,
                worksheets: vec![],
                presentation_slides: vec![],
            }
        } else if data.contains("unsupported") {
            ExtractionResult {
                job_id: request.job_id,
                state: ExtractionState::Unsupported,
                segments: Vec::new(),
                warnings: Vec::new(),
                statistics: ExtractionStatistics {
                    input_bytes: request.bytes.len() as u64,
                    output_text_bytes: 0,
                    segment_count: 0,
                    elapsed_ms: 0,
                },
                failure: Some(ExtractionFailure::UnsupportedFormat),
                text_metadata: None,
                pdf_metadata: None,
                document_parts: vec![],
                parser_identity: None,
                worksheets: vec![],
                presentation_slides: vec![],
            }
        } else if data.contains("partial") {
            let mut result = synthetic_result(request, budget);
            result.state = ExtractionState::Partial;
            result.warnings.push(ExtractionWarning {
                kind: ExtractionWarningKind::Truncated,
                message: "synthetic partial result".into(),
            });
            result
        } else {
            let mut request = request;
            if request.format_hint == crate::DocumentFormat::Unknown
                || request.format_hint == crate::DocumentFormat::Synthetic
            {
                let inferred = crate::text::identify_format(request.filename_hint.as_deref());
                if inferred != crate::DocumentFormat::Unknown {
                    request.format_hint = inferred;
                }
            }
            if matches!(
                request.format_hint,
                crate::DocumentFormat::PlainText
                    | crate::DocumentFormat::SourceCode
                    | crate::DocumentFormat::Pdf
            ) {
                let registry = crate::ParserRegistry::with_document_parsers();
                registry.extract(&request, budget, &crate::Cancellation::default())
            } else {
                synthetic_result(request, budget)
            }
        };
        let frame = crate::ipc::encode_message(
            &IpcMessage::Result(result),
            budget.limits.max_ipc_response_bytes,
        )?;
        crate::ipc::write_frame(&mut output, &frame, budget.limits.max_ipc_response_bytes)?;
    }
}

/// Controlled native fixture only; never registered for Office extraction.
#[doc(hidden)]
pub fn probe_synthetic_office_package(
    request: &ExtractionRequest,
    budget: &ResourceBudget,
) -> ExtractionResult {
    crate::office::probe(request, budget, &crate::Cancellation::default())
}

/// Debug-only native regression harness; never used by registry dispatch.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn probe_synthetic_docx_core(
    request: &ExtractionRequest,
    budget: &ResourceBudget,
    cancellation: &crate::Cancellation,
) -> ExtractionResult {
    crate::office::docx::extract(request, budget, cancellation)
}

fn synthetic_result(request: ExtractionRequest, budget: &ResourceBudget) -> ExtractionResult {
    let cancellation = crate::Cancellation::default();
    SyntheticEchoParser.extract(&request, budget, &cancellation)
}

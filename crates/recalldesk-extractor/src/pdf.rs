use crate::{
    Cancellation, DetectedEncoding, DocumentFormat, ExtractionFailure, ExtractionResult,
    ExtractionState, ExtractionStatistics, ExtractionWarning, ExtractionWarningKind, Parser,
    ParserCapabilities, PdfMetadata, SegmentKind, SourceLanguage, SourceLocation, TextMetadata,
    TextSegment,
};
use lopdf::{LoadOptions, Object, ObjectId};
use recalldesk_database::ResourceBudget;
use std::collections::HashSet;
use std::time::Instant;

pub struct PdfParser;

impl Parser for PdfParser {
    fn capabilities(&self) -> ParserCapabilities {
        ParserCapabilities {
            name: "lopdf-digital-text".into(),
            version: 1,
            formats: vec![DocumentFormat::Pdf],
        }
    }

    fn extract(
        &self,
        request: &crate::ExtractionRequest,
        budget: &ResourceBudget,
        cancellation: &Cancellation,
    ) -> ExtractionResult {
        extract_pdf(request, budget, cancellation)
    }
}

pub fn extract_pdf(
    request: &crate::ExtractionRequest,
    budget: &ResourceBudget,
    cancellation: &Cancellation,
) -> ExtractionResult {
    let started = Instant::now();
    if cancellation.is_cancelled() {
        return terminal(
            request,
            ExtractionState::Cancelled,
            Vec::new(),
            Vec::new(),
            ExtractionFailure::Cancelled,
            None,
            started.elapsed().as_millis() as u64,
        );
    }
    if request.bytes.len() as u64 > budget.limits.max_input_bytes {
        return terminal(
            request,
            ExtractionState::ResourceLimitExceeded,
            Vec::new(),
            Vec::new(),
            ExtractionFailure::ResourceLimitExceeded,
            some_pdf_metadata(0, 0, 0, 0, false),
            started.elapsed().as_millis() as u64,
        );
    }
    if !request.bytes.starts_with(b"%PDF-") {
        return terminal(
            request,
            ExtractionState::Unsupported,
            Vec::new(),
            vec![ExtractionWarning {
                kind: ExtractionWarningKind::HeuristicFormat,
                message: "invalid or missing PDF signature".into(),
            }],
            ExtractionFailure::UnsupportedFormat,
            None,
            started.elapsed().as_millis() as u64,
        );
    }

    if request.bytes.windows(8).any(|window| window == b"/Encrypt") {
        return terminal(
            request,
            ExtractionState::Encrypted,
            Vec::new(),
            Vec::new(),
            ExtractionFailure::EncryptedDocument,
            some_pdf_metadata(0, 0, 0, 0, true),
            started.elapsed().as_millis() as u64,
        );
    }

    let max_stream = budget
        .limits
        .max_pdf_decompressed_stream_bytes
        .min(usize::MAX as u64) as usize;
    let options = LoadOptions {
        strict: true,
        max_decompressed_size: Some(max_stream),
        ..LoadOptions::default()
    };
    let document = match lopdf::Document::load_mem_with_options(&request.bytes, options) {
        Ok(document) => document,
        Err(_) => {
            return terminal(
                request,
                ExtractionState::ParserFailed,
                Vec::new(),
                vec![ExtractionWarning {
                    kind: ExtractionWarningKind::MalformedEncoding,
                    message: "malformed PDF structure".into(),
                }],
                ExtractionFailure::ParserFailed("malformed PDF document".into()),
                None,
                started.elapsed().as_millis() as u64,
            );
        }
    };
    if document.is_encrypted() {
        return terminal(
            request,
            ExtractionState::Encrypted,
            Vec::new(),
            Vec::new(),
            ExtractionFailure::EncryptedDocument,
            some_pdf_metadata(0, 0, 0, 0, true),
            started.elapsed().as_millis() as u64,
        );
    }
    if document.objects.len() > budget.limits.max_pdf_objects as usize {
        return terminal(
            request,
            ExtractionState::ResourceLimitExceeded,
            Vec::new(),
            Vec::new(),
            ExtractionFailure::ResourceLimitExceeded,
            some_pdf_metadata(0, 0, 0, 0, false),
            started.elapsed().as_millis() as u64,
        );
    }

    let mut aggregate_decompressed = 0u64;
    for object in document.objects.values() {
        if cancellation.is_cancelled() {
            return terminal(
                request,
                ExtractionState::Cancelled,
                Vec::new(),
                Vec::new(),
                ExtractionFailure::Cancelled,
                None,
                started.elapsed().as_millis() as u64,
            );
        }
        let Ok(stream) = object.as_stream() else {
            continue;
        };
        if stream.content.len() as u64 > budget.limits.max_pdf_stream_bytes {
            return terminal(
                request,
                ExtractionState::ResourceLimitExceeded,
                Vec::new(),
                Vec::new(),
                ExtractionFailure::ResourceLimitExceeded,
                None,
                started.elapsed().as_millis() as u64,
            );
        }
        let decoded = match stream.decompressed_content_with_limit(max_stream) {
            Ok(decoded) => decoded,
            Err(_) => {
                return terminal(
                    request,
                    ExtractionState::ResourceLimitExceeded,
                    Vec::new(),
                    Vec::new(),
                    ExtractionFailure::ResourceLimitExceeded,
                    None,
                    started.elapsed().as_millis() as u64,
                );
            }
        };
        aggregate_decompressed = match aggregate_decompressed.checked_add(decoded.len() as u64) {
            Some(value) => value,
            None => {
                return terminal(
                    request,
                    ExtractionState::ResourceLimitExceeded,
                    Vec::new(),
                    Vec::new(),
                    ExtractionFailure::ResourceLimitExceeded,
                    None,
                    started.elapsed().as_millis() as u64,
                );
            }
        };
        if aggregate_decompressed > budget.limits.max_decompressed_bytes {
            return terminal(
                request,
                ExtractionState::ResourceLimitExceeded,
                Vec::new(),
                Vec::new(),
                ExtractionFailure::ResourceLimitExceeded,
                None,
                started.elapsed().as_millis() as u64,
            );
        }
        if stream.content.is_empty() {
            continue;
        }
        if decoded.len() as u128
            > stream.content.len().max(1) as u128 * budget.limits.max_compression_ratio as u128
        {
            return terminal(
                request,
                ExtractionState::ResourceLimitExceeded,
                Vec::new(),
                Vec::new(),
                ExtractionFailure::ResourceLimitExceeded,
                None,
                started.elapsed().as_millis() as u64,
            );
        }
    }

    match validate_pdf_page_tree(&document, budget.limits.max_document_pages) {
        Ok(()) => {}
        Err(PageTreeError::Limit) => {
            return terminal(
                request,
                ExtractionState::ResourceLimitExceeded,
                Vec::new(),
                Vec::new(),
                ExtractionFailure::ResourceLimitExceeded,
                some_pdf_metadata(0, 0, 0, 0, false),
                started.elapsed().as_millis() as u64,
            );
        }
        Err(PageTreeError::Malformed) => {
            return terminal(
                request,
                ExtractionState::ParserFailed,
                Vec::new(),
                vec![ExtractionWarning {
                    kind: ExtractionWarningKind::MalformedEncoding,
                    message: "cyclic or excessively deep PDF page tree".into(),
                }],
                ExtractionFailure::ParserFailed("invalid PDF page tree".into()),
                None,
                started.elapsed().as_millis() as u64,
            );
        }
    }
    let pages = document.get_pages();
    let total_pages = pages.len().min(u32::MAX as usize) as u32;
    if total_pages > budget.limits.max_document_pages {
        return terminal(
            request,
            ExtractionState::ResourceLimitExceeded,
            Vec::new(),
            Vec::new(),
            ExtractionFailure::ResourceLimitExceeded,
            some_pdf_metadata(total_pages, 0, 0, 0, false),
            started.elapsed().as_millis() as u64,
        );
    }
    let mut segments = Vec::new();
    let mut warnings = Vec::new();
    let mut pages_with_text = 0u32;
    let mut pages_without_text = 0u32;
    let mut processed_pages = 0u32;
    let mut output_bytes = 0u64;
    let mut partial = false;
    let mut resource_limited = false;
    let mut extraction_remaining = budget
        .limits
        .max_decompressed_bytes
        .saturating_sub(aggregate_decompressed);

    for page_number in pages.keys().copied() {
        if cancellation.is_cancelled() {
            return terminal(
                request,
                ExtractionState::Cancelled,
                segments,
                warnings,
                ExtractionFailure::Cancelled,
                some_pdf_metadata(
                    total_pages,
                    processed_pages,
                    pages_with_text,
                    pages_without_text,
                    false,
                ),
                started.elapsed().as_millis() as u64,
            );
        }
        let page_limit = max_stream.min(extraction_remaining as usize);
        if page_limit == 0 {
            resource_limited = true;
            break;
        }
        let chunks = document.extract_text_chunks_with_limit(&[page_number], page_limit);
        extraction_remaining = extraction_remaining.saturating_sub(page_limit as u64);
        let mut page_text = String::new();
        for chunk in chunks {
            match chunk {
                Ok(text) => {
                    if text.len() as u64 > budget.limits.max_output_text_bytes
                        || text.len() as u64 > budget.limits.max_decoded_text_bytes
                    {
                        resource_limited = true;
                        break;
                    }
                    if page_text.len().checked_add(text.len()).is_none() {
                        resource_limited = true;
                        break;
                    }
                    page_text.push_str(&text);
                }
                Err(_) => {
                    partial = true;
                    warnings.push(ExtractionWarning {
                        kind: ExtractionWarningKind::Truncated,
                        message: "a PDF page exceeded or failed extraction limits".into(),
                    });
                }
            }
        }
        processed_pages = processed_pages.saturating_add(1);
        if page_text.trim().is_empty() {
            pages_without_text = pages_without_text.saturating_add(1);
            warnings.push(ExtractionWarning {
                kind: ExtractionWarningKind::PossibleOcr,
                message: "page may be empty or image-only; OCR was not performed".into(),
            });
        } else {
            let text_len = page_text.len() as u64;
            if text_len > budget.limits.max_output_text_bytes
                || output_bytes.checked_add(text_len).is_none()
                || output_bytes.saturating_add(text_len) > budget.limits.max_output_text_bytes
                || text_len > budget.limits.max_decoded_text_bytes
            {
                resource_limited = true;
                break;
            }
            if segments.len() >= budget.limits.max_segments as usize {
                partial = true;
                warnings.push(ExtractionWarning {
                    kind: ExtractionWarningKind::Truncated,
                    message: "PDF segment limit reached".into(),
                });
                break;
            }
            output_bytes = output_bytes.saturating_add(text_len);
            pages_with_text = pages_with_text.saturating_add(1);
            segments.push(TextSegment {
                kind: SegmentKind::Page,
                location: SourceLocation::Page {
                    number: page_number,
                },
                text: page_text,
            });
        }
    }

    let pdf_metadata = some_pdf_metadata(
        total_pages,
        processed_pages,
        pages_with_text,
        pages_without_text,
        false,
    );
    if resource_limited {
        return ExtractionResult {
            job_id: request.job_id,
            state: ExtractionState::ResourceLimitExceeded,
            segments: Vec::new(),
            warnings,
            statistics: ExtractionStatistics {
                input_bytes: request.bytes.len() as u64,
                output_text_bytes: output_bytes,
                segment_count: segments.len().min(u32::MAX as usize) as u32,
                elapsed_ms: started.elapsed().as_millis() as u64,
            },
            failure: Some(ExtractionFailure::ResourceLimitExceeded),
            text_metadata: Some(TextMetadata {
                encoding: DetectedEncoding::Utf8,
                language: SourceLanguage::Unknown,
            }),
            pdf_metadata,
            document_parts: vec![],
            parser_identity: None,
            worksheets: vec![],
            presentation_slides: vec![],
        };
    }
    ExtractionResult {
        job_id: request.job_id,
        state: if partial {
            ExtractionState::Partial
        } else {
            ExtractionState::Completed
        },
        segments,
        warnings,
        statistics: ExtractionStatistics {
            input_bytes: request.bytes.len() as u64,
            output_text_bytes: output_bytes,
            segment_count: pages_with_text,
            elapsed_ms: started.elapsed().as_millis() as u64,
        },
        failure: None,
        text_metadata: Some(TextMetadata {
            encoding: DetectedEncoding::Utf8,
            language: SourceLanguage::Unknown,
        }),
        pdf_metadata,
        document_parts: vec![],
        parser_identity: None,
        worksheets: vec![],
        presentation_slides: vec![],
    }
}

enum PageTreeError {
    Limit,
    Malformed,
}

fn validate_pdf_page_tree(document: &lopdf::Document, max_pages: u32) -> Result<(), PageTreeError> {
    fn visit(
        document: &lopdf::Document,
        id: ObjectId,
        seen: &mut HashSet<ObjectId>,
        depth: usize,
        count: &mut u32,
        max_pages: u32,
    ) -> Result<(), PageTreeError> {
        if depth > 256 || !seen.insert(id) {
            return Err(PageTreeError::Malformed);
        }
        let dict = document
            .get_dictionary(id)
            .map_err(|_| PageTreeError::Malformed)?;
        match dict.get_type().map_err(|_| PageTreeError::Malformed)? {
            b"Page" => {
                *count = count.checked_add(1).ok_or(PageTreeError::Malformed)?;
                if *count > max_pages {
                    return Err(PageTreeError::Limit);
                }
                Ok(())
            }
            b"Pages" => {
                let kids = dict
                    .get(b"Kids")
                    .ok()
                    .and_then(|object| object.as_array().ok())
                    .ok_or(PageTreeError::Malformed)?;
                for kid in kids {
                    let Object::Reference(kid_id) = kid else {
                        continue;
                    };
                    visit(document, *kid_id, seen, depth + 1, count, max_pages)?;
                }
                Ok(())
            }
            _ => Err(PageTreeError::Malformed),
        }
    }

    let root = document
        .catalog()
        .ok()
        .and_then(|catalog| catalog.get(b"Pages").ok().cloned())
        .and_then(|object| match object {
            Object::Reference(id) => Some(id),
            _ => None,
        })
        .ok_or(PageTreeError::Malformed)?;
    visit(document, root, &mut HashSet::new(), 0, &mut 0, max_pages)
}

fn some_pdf_metadata(
    total_pages: u32,
    processed_pages: u32,
    pages_with_text: u32,
    pages_without_text: u32,
    encrypted: bool,
) -> Option<PdfMetadata> {
    Some(PdfMetadata {
        total_pages,
        processed_pages,
        pages_with_text,
        pages_without_text,
        encrypted,
    })
}

fn terminal(
    request: &crate::ExtractionRequest,
    state: ExtractionState,
    segments: Vec<TextSegment>,
    warnings: Vec<ExtractionWarning>,
    failure: ExtractionFailure,
    pdf_metadata: Option<PdfMetadata>,
    elapsed_ms: u64,
) -> ExtractionResult {
    let output_bytes = segments
        .iter()
        .try_fold(0u64, |sum, segment| {
            sum.checked_add(segment.text.len() as u64)
        })
        .unwrap_or(0);
    ExtractionResult {
        job_id: request.job_id,
        state,
        segments,
        warnings,
        statistics: ExtractionStatistics {
            input_bytes: request.bytes.len() as u64,
            output_text_bytes: output_bytes,
            segment_count: 0,
            elapsed_ms,
        },
        failure: Some(failure),
        text_metadata: None,
        pdf_metadata,
        document_parts: vec![],
        parser_identity: None,
        worksheets: vec![],
        presentation_slides: vec![],
    }
}

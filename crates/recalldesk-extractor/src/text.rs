use crate::{
    DetectedEncoding, DocumentFormat, ExtractionFailure, ExtractionResult, ExtractionState,
    ExtractionStatistics, ExtractionWarning, ExtractionWarningKind, Parser, ParserCapabilities,
    SegmentKind, SourceLanguage, SourceLocation, TextMetadata, TextSegment,
};
use recalldesk_database::ResourceBudget;
use std::time::Instant;

#[derive(Debug, Clone)]
struct DecodedText {
    text: String,
    encoding: DetectedEncoding,
    bom_bytes: u64,
}

pub fn identify_format(filename_hint: Option<&str>) -> DocumentFormat {
    let Some(name) = filename_hint else {
        return DocumentFormat::Unknown;
    };
    let lower = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(name)
        .to_ascii_lowercase();
    let ext = lower.rsplit('.').next().unwrap_or("");
    match ext {
        "pdf" => DocumentFormat::Pdf,
        "txt" | "log" | "md" | "markdown" | "rst" | "csv" | "tsv" | "cfg" | "conf"
        | "properties" | "env" | "ini" => DocumentFormat::PlainText,
        "py" | "java" | "c" | "h" | "cc" | "cpp" | "hpp" | "rs" | "go" | "js" | "jsx" | "ts"
        | "tsx" | "html" | "htm" | "css" | "sql" | "ps1" | "psm1" | "psd1" | "sh" | "bash"
        | "bat" | "cmd" | "json" | "xml" | "yaml" | "yml" | "toml" => DocumentFormat::SourceCode,
        _ => DocumentFormat::Unknown,
    }
}

pub fn identify_language(filename_hint: Option<&str>) -> SourceLanguage {
    let Some(name) = filename_hint else {
        return SourceLanguage::Unknown;
    };
    let lower = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(name)
        .to_ascii_lowercase();
    let ext = lower.rsplit('.').next().unwrap_or("");
    match ext {
        "md" | "markdown" => SourceLanguage::Markdown,
        "rst" => SourceLanguage::RestructuredText,
        "csv" => SourceLanguage::Csv,
        "tsv" => SourceLanguage::Tsv,
        "cfg" | "conf" | "properties" | "env" => SourceLanguage::Config,
        "ini" => SourceLanguage::Ini,
        "py" => SourceLanguage::Python,
        "java" => SourceLanguage::Java,
        "c" | "h" => SourceLanguage::C,
        "cc" | "cpp" | "hpp" => SourceLanguage::Cpp,
        "rs" => SourceLanguage::Rust,
        "go" => SourceLanguage::Go,
        "js" | "jsx" => SourceLanguage::JavaScript,
        "ts" | "tsx" => SourceLanguage::TypeScript,
        "html" | "htm" => SourceLanguage::Html,
        "css" => SourceLanguage::Css,
        "sql" => SourceLanguage::Sql,
        "ps1" | "psm1" | "psd1" => SourceLanguage::PowerShell,
        "sh" | "bash" => SourceLanguage::Shell,
        "bat" | "cmd" => SourceLanguage::Batch,
        "json" => SourceLanguage::Json,
        "xml" => SourceLanguage::Xml,
        "yaml" | "yml" => SourceLanguage::Yaml,
        "toml" => SourceLanguage::Toml,
        "txt" | "log" => SourceLanguage::PlainText,
        _ => SourceLanguage::Unknown,
    }
}

pub struct PlainTextParser;

impl Parser for PlainTextParser {
    fn capabilities(&self) -> ParserCapabilities {
        ParserCapabilities {
            name: "trusted-plain-text".into(),
            version: 1,
            formats: vec![DocumentFormat::PlainText],
        }
    }

    fn extract(
        &self,
        request: &crate::ExtractionRequest,
        budget: &ResourceBudget,
        cancellation: &crate::Cancellation,
    ) -> ExtractionResult {
        extract_text(request, budget, cancellation)
    }
}

pub struct SourceCodeParser;

impl Parser for SourceCodeParser {
    fn capabilities(&self) -> ParserCapabilities {
        ParserCapabilities {
            name: "trusted-source-code".into(),
            version: 1,
            formats: vec![DocumentFormat::SourceCode],
        }
    }

    fn extract(
        &self,
        request: &crate::ExtractionRequest,
        budget: &ResourceBudget,
        cancellation: &crate::Cancellation,
    ) -> ExtractionResult {
        extract_text(request, budget, cancellation)
    }
}

pub fn extract_text(
    request: &crate::ExtractionRequest,
    budget: &ResourceBudget,
    cancellation: &crate::Cancellation,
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
            None,
            started.elapsed().as_millis() as u64,
        );
    }
    let decoded = match decode_text(&request.bytes, cancellation) {
        Err(TextDecodeFailure::Cancelled) => {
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
        Ok(decoded) => decoded,
        Err(TextDecodeFailure::MalformedEncoding) => {
            return terminal(
                request,
                ExtractionState::ParserFailed,
                Vec::new(),
                Vec::new(),
                ExtractionFailure::ParserFailed("malformed text encoding".into()),
                None,
                started.elapsed().as_millis() as u64,
            );
        }
        Err(TextDecodeFailure::Binary) => {
            let warning = ExtractionWarning {
                kind: ExtractionWarningKind::BinaryHeuristic,
                message: "binary content heuristic rejected".into(),
            };
            return terminal(
                request,
                ExtractionState::Unsupported,
                Vec::new(),
                vec![warning],
                ExtractionFailure::UnsupportedFormat,
                None,
                started.elapsed().as_millis() as u64,
            );
        }
        Err(TextDecodeFailure::UnsupportedLegacy) => {
            let warning = ExtractionWarning {
                kind: ExtractionWarningKind::UnsupportedEncoding,
                message: "unsupported legacy text encoding".into(),
            };
            return terminal(
                request,
                ExtractionState::Unsupported,
                Vec::new(),
                vec![warning],
                ExtractionFailure::UnsupportedFormat,
                None,
                started.elapsed().as_millis() as u64,
            );
        }
    };
    if decoded.text.len() as u64 > budget.limits.max_decoded_text_bytes
        || decoded.text.len() as u64 > budget.limits.max_output_text_bytes
    {
        return terminal(
            request,
            ExtractionState::ResourceLimitExceeded,
            Vec::new(),
            Vec::new(),
            ExtractionFailure::ResourceLimitExceeded,
            Some(TextMetadata {
                encoding: decoded.encoding,
                language: identify_language(request.filename_hint.as_deref()),
            }),
            started.elapsed().as_millis() as u64,
        );
    }

    let mut segments = Vec::new();
    let mut warnings = Vec::new();
    let (lines, cancelled) = split_lines(
        &decoded.text,
        &request.bytes,
        decoded.bom_bytes,
        cancellation,
    );
    if cancelled {
        return terminal(
            request,
            ExtractionState::Cancelled,
            Vec::new(),
            Vec::new(),
            ExtractionFailure::Cancelled,
            Some(TextMetadata {
                encoding: decoded.encoding,
                language: identify_language(request.filename_hint.as_deref()),
            }),
            started.elapsed().as_millis() as u64,
        );
    }
    if lines.len() > budget.limits.max_segments as usize {
        warnings.push(ExtractionWarning {
            kind: ExtractionWarningKind::Truncated,
            message: "segment limit reached".into(),
        });
    }
    let limit = budget.limits.max_segments as usize;
    for (line_index, line) in lines.iter().take(limit).enumerate() {
        if cancellation.is_cancelled() {
            return terminal(
                request,
                ExtractionState::Cancelled,
                segments,
                warnings,
                ExtractionFailure::Cancelled,
                Some(TextMetadata {
                    encoding: decoded.encoding,
                    language: identify_language(request.filename_hint.as_deref()),
                }),
                started.elapsed().as_millis() as u64,
            );
        }
        let source_location = if line.available {
            SourceLocation::Line {
                number: line_index as u32 + 1,
                start_byte: line.start_byte,
                end_byte: line.end_byte,
            }
        } else {
            SourceLocation::LineRange {
                start: line_index as u32 + 1,
                end: line_index as u32 + 1,
            }
        };
        segments.push(TextSegment {
            kind: SegmentKind::Line,
            location: source_location,
            text: line.text.clone(),
        });
    }
    let state = if lines.len() > limit {
        ExtractionState::Partial
    } else {
        ExtractionState::Completed
    };
    if decoded.encoding == DetectedEncoding::Unsupported {
        warnings.push(ExtractionWarning {
            kind: ExtractionWarningKind::UnsupportedEncoding,
            message: "unsupported encoding".into(),
        });
    }
    let metadata = TextMetadata {
        encoding: decoded.encoding,
        language: identify_language(request.filename_hint.as_deref()),
    };
    let output_bytes = segments.iter().try_fold(0u64, |sum, segment| {
        sum.checked_add(segment.text.len() as u64)
    });
    let Some(output_bytes) = output_bytes else {
        return terminal(
            request,
            ExtractionState::ResourceLimitExceeded,
            Vec::new(),
            warnings,
            ExtractionFailure::ResourceLimitExceeded,
            Some(metadata),
            started.elapsed().as_millis() as u64,
        );
    };
    if output_bytes > budget.limits.max_output_text_bytes {
        return terminal(
            request,
            ExtractionState::ResourceLimitExceeded,
            Vec::new(),
            warnings,
            ExtractionFailure::ResourceLimitExceeded,
            Some(metadata),
            started.elapsed().as_millis() as u64,
        );
    }
    ExtractionResult {
        job_id: request.job_id,
        state,
        segments,
        warnings,
        statistics: ExtractionStatistics {
            input_bytes: request.bytes.len() as u64,
            output_text_bytes: output_bytes,
            segment_count: budget
                .limits
                .max_segments
                .min(lines.len().min(u32::MAX as usize) as u32),
            elapsed_ms: started.elapsed().as_millis() as u64,
        },
        failure: None,
        text_metadata: Some(metadata),
        pdf_metadata: None,
        document_parts: vec![],
        parser_identity: None,
        worksheets: vec![],
        presentation_slides: vec![],
    }
}

#[derive(Debug, Clone, Copy)]
enum TextDecodeFailure {
    MalformedEncoding,
    Binary,
    UnsupportedLegacy,
    Cancelled,
}

fn decode_text(
    bytes: &[u8],
    cancellation: &crate::Cancellation,
) -> Result<DecodedText, TextDecodeFailure> {
    if cancellation.is_cancelled() {
        return Err(TextDecodeFailure::Cancelled);
    }
    if bytes.len() >= 2 {
        if bytes.starts_with(&[0xff, 0xfe]) {
            return decode_utf16(bytes, 2, false, cancellation);
        }
        if bytes.starts_with(&[0xfe, 0xff]) {
            return decode_utf16(bytes, 2, true, cancellation);
        }
    }
    if bytes.is_empty() {
        return Ok(DecodedText {
            text: String::new(),
            encoding: DetectedEncoding::Utf8,
            bom_bytes: 0,
        });
    }
    if bytes.starts_with(&[0xef, 0xbb, 0xbf]) {
        let rest = &bytes[3..];
        if looks_binary(rest) {
            return Err(TextDecodeFailure::Binary);
        }
        let text = std::str::from_utf8(rest).map_err(|_| TextDecodeFailure::MalformedEncoding)?;
        return Ok(DecodedText {
            text: text.to_owned(),
            encoding: DetectedEncoding::Utf8Bom,
            bom_bytes: 3,
        });
    }
    if looks_binary(bytes) {
        return Err(TextDecodeFailure::Binary);
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => {
            if cancellation.is_cancelled() {
                return Err(TextDecodeFailure::Cancelled);
            }
            let encoding = if text.is_ascii() {
                DetectedEncoding::Ascii
            } else {
                DetectedEncoding::Utf8
            };
            Ok(DecodedText {
                text: text.to_owned(),
                encoding,
                bom_bytes: 0,
            })
        }
        Err(error) if error.valid_up_to() < bytes.len() => {
            if bytes.iter().any(|b| matches!(b, 0x80..=0x9f)) {
                return Err(TextDecodeFailure::UnsupportedLegacy);
            }
            Err(TextDecodeFailure::MalformedEncoding)
        }
        Err(_) => Err(TextDecodeFailure::MalformedEncoding),
    }
}

fn decode_utf16(
    bytes: &[u8],
    bom: usize,
    big_endian: bool,
    cancellation: &crate::Cancellation,
) -> Result<DecodedText, TextDecodeFailure> {
    let rest = &bytes[bom..];
    if !rest.len().is_multiple_of(2) {
        return Err(TextDecodeFailure::MalformedEncoding);
    }
    let mut units = Vec::with_capacity(rest.len() / 2);
    for offset in (0..rest.len()).step_by(2) {
        if cancellation.is_cancelled() {
            return Err(TextDecodeFailure::Cancelled);
        }
        units.push(if big_endian {
            u16::from_be_bytes([rest[offset], rest[offset + 1]])
        } else {
            u16::from_le_bytes([rest[offset], rest[offset + 1]])
        });
    }
    if cancellation.is_cancelled() {
        return Err(TextDecodeFailure::Cancelled);
    }
    let text = String::from_utf16(&units).map_err(|_| TextDecodeFailure::MalformedEncoding)?;
    Ok(DecodedText {
        text,
        encoding: if big_endian {
            DetectedEncoding::Utf16BeBom
        } else {
            DetectedEncoding::Utf16LeBom
        },
        bom_bytes: bom as u64,
    })
}

fn looks_binary(bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        return false;
    }
    if bytes.starts_with(&[0x50, 0x4b, 0x03, 0x04])
        || bytes.starts_with(&[0x25, 0x50, 0x44, 0x46])
        || bytes.starts_with(&[0x89, 0x50, 0x4e, 0x47])
        || bytes.starts_with(&[0x7f, 0x45, 0x4c, 0x46])
        || bytes.starts_with(&[0x4d, 0x5a])
        || bytes.starts_with(&[0xd0, 0xcf, 0x11, 0xe0])
    {
        return true;
    }
    if bytes.iter().take(1024).any(|byte| *byte == 0) {
        return true;
    }
    let sample = &bytes[..bytes.len().min(4096)];
    let control = sample
        .iter()
        .filter(|b| {
            let b = **b;
            (b < 32 && !matches!(b, b'\n' | b'\r' | b'\t')) || b == 127
        })
        .count();
    control * 100 > sample.len() * 5
}

#[derive(Debug, Clone)]
struct LineRange {
    text: String,
    start_byte: u64,
    end_byte: u64,
    available: bool,
}

fn split_lines(
    text: &str,
    source: &[u8],
    bom_bytes: u64,
    cancellation: &crate::Cancellation,
) -> (Vec<LineRange>, bool) {
    let mut lines = Vec::new();
    if text.is_empty() {
        return (lines, cancellation.is_cancelled());
    }

    let utf16 = source.len() >= 2
        && (source.starts_with(&[0xff, 0xfe]) || source.starts_with(&[0xfe, 0xff]));
    let mut line_start_text = 0usize;
    let mut line_start_units = 0u64;
    let mut utf16_units = 0u64;
    let mut skip_lf = false;

    for (byte_index, ch) in text.char_indices() {
        if cancellation.is_cancelled() {
            return (lines, true);
        }
        if skip_lf {
            skip_lf = false;
            continue;
        }
        if matches!(ch, '\r' | '\n') {
            let source_start = if utf16 {
                bom_bytes.saturating_add(line_start_units.saturating_mul(2))
            } else {
                bom_bytes.saturating_add(line_start_text as u64)
            };
            let source_end = if utf16 {
                bom_bytes.saturating_add(utf16_units.saturating_mul(2))
            } else {
                bom_bytes.saturating_add(byte_index as u64)
            };
            lines.push(LineRange {
                text: text[line_start_text..byte_index].to_owned(),
                start_byte: source_start,
                end_byte: source_end,
                available: source_end >= source_start && source_end <= source.len() as u64,
            });
            if ch == '\r' && text[byte_index + ch.len_utf8()..].starts_with('\n') {
                if utf16 {
                    utf16_units = utf16_units.saturating_add(2);
                }
                line_start_text = byte_index + 2;
                line_start_units = utf16_units;
                skip_lf = true;
            } else {
                if utf16 {
                    utf16_units = utf16_units.saturating_add(1);
                }
                line_start_text = byte_index + ch.len_utf8();
                line_start_units = utf16_units;
            }
        } else if utf16 {
            utf16_units = utf16_units.saturating_add(ch.len_utf16() as u64);
        }
    }

    if line_start_text < text.len() {
        let source_start = if utf16 {
            bom_bytes.saturating_add(line_start_units.saturating_mul(2))
        } else {
            bom_bytes.saturating_add(line_start_text as u64)
        };
        let source_end = source.len() as u64;
        lines.push(LineRange {
            text: text[line_start_text..].to_owned(),
            start_byte: source_start,
            end_byte: source_end,
            available: source_end >= source_start && source_end <= source.len() as u64,
        });
    }
    (lines, false)
}

fn terminal(
    request: &crate::ExtractionRequest,
    state: ExtractionState,
    segments: Vec<TextSegment>,
    warnings: Vec<ExtractionWarning>,
    failure: ExtractionFailure,
    text_metadata: Option<TextMetadata>,
    elapsed_ms: u64,
) -> ExtractionResult {
    let output = segments.iter().try_fold(0u64, |sum, segment| {
        sum.checked_add(segment.text.len() as u64)
    });
    let segment_count = segments.len().min(u32::MAX as usize) as u32;
    ExtractionResult {
        job_id: request.job_id,
        state,
        segments,
        warnings,
        statistics: ExtractionStatistics {
            input_bytes: request.bytes.len() as u64,
            output_text_bytes: output.unwrap_or(0),
            segment_count,
            elapsed_ms,
        },
        failure: Some(failure),
        text_metadata,
        pdf_metadata: None,
        document_parts: vec![],
        parser_identity: None,
        worksheets: vec![],
        presentation_slides: vec![],
    }
}
